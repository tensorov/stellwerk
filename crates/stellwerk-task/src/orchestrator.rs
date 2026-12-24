//! # Orchestration launch: the only production path to the engine
//!
//! Here three things converge, which previously lived separately: the sandbox collects
//! `bwrap`-command, environment is cleared and filled only with authorized
//! variable, and it executes all of this adapter. Order is mandatory: `Sandbox::command`
//! is called BEFORE `EngineAdapter::session`, and the result is passed to it. Adapter
//! does not assemble the command itself - otherwise `bwrap` and `env_clear` remains decoration, not
//! guarantee (ADR-0016).
//!
//! Second production path is not present: `SandboxWorker` — the only implementation
//! `Worker` in this crate, and it does not collect a team itself in any branch.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stellwerk_core::contract::{Event, NetworkPolicy, RiskClass};
use stellwerk_gateway::permission::{Permission, PermissionError, ToolRisk, RISK_PERMISSION};
use thiserror::Error;

use crate::m5::ephemeral_canary::{AccessObservation, CanaryWatcher, EphemeralCanary};
use crate::m5::sandbox_bwrap::Sandbox;
use crate::m5::secrets::{AgentEnv, SecretError, Token};
use crate::m5::{EngineAdapter, SessionOutcome};
use crate::runner::{
    stop_reason_from, verdict_for, Call, ExecOutcome, Progress, RiskRegistry, RunOutcome,
    StopFacts, Worker, WorkerError,
};

// ═══════════════════════════════════════════════════════════════════════════
// Risk registry: the tool class lives in CODE, not in the repository config
// ═══════════════════════════════════════════════════════════════════════════

/// Registry entry: which module owns the tool and what is its risk class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolEntry {
    /// Module — owner of the tool.
    pub module: &'static str,
    /// Tool name.
    pub tool: &'static str,
    /// Risk class assigned to the operation.
    pub class: RiskClass,
}

/// Static risk registry.
#[derive(Debug, Clone, Copy)]
pub struct StaticRegistry(pub &'static [ToolEntry]);

impl RiskRegistry for StaticRegistry {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
        risk_for_in(self.0, tool, module)
    }
}

/// Stellwerk Tools Registry — the only authority on risk class.
///
/// Lives in CODE, not in repository config: the config is edited with the same PR that
/// adds the tool, and the author would have granted permission to themselves (ADR-0017).
/// Classes are assigned by meaning of the operation (the class belongs to the operation, not the module),
/// not copied from the config. An instrument outside this list is not 'R0 by
/// default', but `Unclassified`: unknown does not become allowed
/// reading (law 6).
///
/// Here are only instruments existing in production. Fixture agent CLI
/// (`stellwerk-cli run`) this does not include: the class is declared in the registry,
/// which CLI collects from itself (`main.rs`), otherwise the fixture would have obtained
/// production-registry approval issued by itself.
pub const TOOL_REGISTRY: &[ToolEntry] = &[
    // gate_report — a snapshot for reading, no side effects.
    ToolEntry {
        module: "polyforge",
        tool: "gate_report",
        class: RiskClass::R0,
    },
    // gate_evaluate — calculates the verdict and changes the gate's state within the run.
    ToolEntry {
        module: "polyforge",
        tool: "gate_evaluate",
        class: RiskClass::R1,
    },
    // evidence_append — adds an entry to the evidence log: local entry.
    ToolEntry {
        module: "polyforge",
        tool: "evidence_append",
        class: RiskClass::R1,
    },
    // evidence_verify — links ToolAttestation, that is, touches the root of trust.
    ToolEntry {
        module: "polyforge",
        tool: "evidence_verify",
        class: RiskClass::R3,
    },
];

pub const PRODUCTION_REGISTRY: StaticRegistry = StaticRegistry(TOOL_REGISTRY);

fn risk_for_in(
    registry: &[ToolEntry],
    tool: &str,
    module: &str,
) -> Result<ToolRisk, PermissionError> {
    let Some(entry) = registry
        .iter()
        .find(|entry| entry.tool == tool && entry.module == module)
    else {
        return Ok(ToolRisk::Unclassified);
    };
    class_covered_in(entry.class, &RISK_PERMISSION).map(|()| ToolRisk::Classified(entry.class))
}

/// Tool risk class — from the Stellwerk registry.
///
/// A tool outside the registry gives `Unclassified`, not `R0`: otherwise unknown
/// tool indistinguishable from permitted reading. Tool class of known tool
/// Checked against the verdict table; absence of a class there - `TableIncomplete`
/// (defect of a crate), which here is not silenced by a quiet refusal.
///
/// The repository configuration is not read at all - this is visible by the signature.
pub fn risk_for(tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
    risk_for_in(TOOL_REGISTRY, tool, module)
}

/// Is the class covered by the verdict table `table`.
///
/// The table is explicitly passed to make the absence of a class observable: working
/// path substitutes the same here `RISK_PERMISSION`, which is the gateway (no copies), but
/// test - is a deliberately incomplete table. Production `RISK_PERMISSION` today
/// is full (R0..R5), so without this door `TableIncomplete` would be unreachable.
pub fn class_covered_in(
    class: RiskClass,
    table: &[(RiskClass, Permission)],
) -> Result<(), PermissionError> {
    if table.iter().any(|(candidate, _)| *candidate == class) {
        Ok(())
    } else {
        Err(PermissionError::TableIncomplete { risk: class })
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Network input gate
// ═══════════════════════════════════════════════════════════════════════════

/// Refusal of the incoming network gate. The reason is mandatory: 'refused' without it
/// Indistinguishable from 'not checked' (Law 6).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("network input gate refused `{url}`: {reason}")]
pub struct NetworkRefusal {
    /// Address that the run attempted to claim.
    pub url: String,
    /// Why the policy did not allow it to pass.
    pub reason: String,
}

/// Is it allowed to attempt to exit by address — until the start of the process.
///
/// This is an incoming gate, not a second egress blockage: `Sandbox::argv` already carries
/// `--unshare-net`, therefore there is absolutely nothing in the network sandbox, and blocking twice
/// nothing. Here it is checked only that the run is ALLOWED to try. Analysis
/// the host is not duplicated - it lives in `NetworkPolicy::allows`; the same call
/// rejects an empty line at `Deny` (contract invariant).
pub fn network_gate(policy: &NetworkPolicy, url: &str) -> Result<(), NetworkRefusal> {
    if policy.allows(url) {
        Ok(())
    } else {
        Err(NetworkRefusal {
            url: url.to_owned(),
            reason: format!("policy {policy:?} does not permit this url"),
        })
    }
}

/// Network run. "Not declared" — separate state, not "allowed
/// all": if output is not declared, there is nothing to gate (law 6).
#[derive(Debug, Clone)]
enum NetworkIntent {
    /// Run did not claim network exit.
    NotRequested,
    /// Run is going to attempt to exit via the address under this policy.
    Attempt { policy: NetworkPolicy, url: String },
}

/// Verdict of the network gate within the record. Three different outcomes, not 'yes/no'.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkVerdict {
    /// Network exit not claimed.
    NotRequested,
    /// Address allowed by policy.
    Allowed(String),
    /// Address rejected by policy.
    Refused(String),
}

/// Input gate record, removed once, until process start.
///
/// Risk class ENTRAPPED here: reading does not recount it by registry, otherwise
/// record would show today's registry, not that by which it was gated (that
/// just the grab, that of `ResolvedExecution`, ADR-0015).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRecord {
    /// Risk class from Stellwerk registry.
    pub risk: ToolRisk,
    /// Network gate verdict.
    pub network: NetworkVerdict,
}

/// Gate state. "Not yet gated," "resolved," and "denied" — three DIFFERENT
/// states, not "yes/no": a denied run has no record, and this is not the
/// same as a run without a gate (Law 6).
#[derive(Debug, Clone)]
enum GateState {
    /// `exec` has not started yet.
    Pending,
    /// Gate removed and record captured.
    Decided(GateRecord),
    /// Gate refused; reason saved.
    Refused(String),
}

/// Source of agent environment variables. Two DIFFERENT states, not "there is a list /
/// no list": explicit set - this is the solution for the caller, while white list is collected
/// existing `AgentEnv::assemble`. Silent substitution of one by another would discard it
/// Checks for duplicate names and token leaks (Law 6).
enum Environment {
    /// Explicit set: what the caller lists, that will be passed to the process.
    Explicit(Vec<(String, String)>),
    /// Assembly through white list via `AgentEnv::assemble`, not inheritance of environment.
    Allowlisted {
        allowlist: Vec<String>,
        host: Vec<(String, String)>,
        token: Token,
    },
}

/// Launch arguments for Pi: exactly one extension and EXPLICIT list of tools.
///
/// `--offline` removes the network, `--no-session` — session record, `--no-extensions` —
/// detection of foreign extensions, `--no-context-files` — pickup `AGENTS.md`.
/// `--api-key` never transmitted: argv is visible in `/proc` any in namespace,
/// Therefore, the key remains on the host and does not enter the process.
pub fn pi_transport_args(extension: &Path, tools: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = [
        "--offline",
        "--no-session",
        "--no-extensions",
        "--no-context-files",
        "-e",
        &extension.display().to_string(),
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let requested: Vec<&str> = tools
        .iter()
        .copied()
        .filter(|tool| !matches!(*tool, "read" | "edit" | "write"))
        .collect();
    if requested.is_empty() {
        args.push("--no-builtin-tools".to_owned());
    } else {
        args.push("--tools".to_owned());
        args.push(requested.join(","));
    }
    args
}

/// Worker, which runs the engine inside the sandbox through an adapter.
///
/// Fields are closed: the program, arguments, budget, and allowed variables are set
/// by the caller during building, not the process environment. The same worker must
/// give the same run in any terminal.
pub struct SandboxWorker<A> {
    adapter: A,
    sandbox: Sandbox,
    program: PathBuf,
    args: Vec<String>,
    budget: Duration,
    environment: Environment,
    spawned: AtomicUsize,
    /// Measurement of the last run. `Worker::exec` Returns `ExecOutcome` with only one
    /// text (signature from M4 is not rewritten), but `evaluate()` requires `RunOutcome`;
    /// therefore measurement lives here and is issued through `last_outcome`/`last_refusal`.
    measure: Arc<Mutex<Measure>>,
    /// Network intent to run, if it is declared. Without declaration, there is nothing to gate.
    network: NetworkIntent,
    /// Host Unix-socket file of the model channel. `None` — channel is not requested; this
    /// differs from "channel unavailable", and argv is then collected as without a channel.
    socket: Option<PathBuf>,
    /// Unix-socket seccomp user-notify for mode `Ask`It is also mounted in
    /// sandbox, but unlike the channel model, it passes the listener to the helper.
    notify: Option<PathBuf>,
    /// Record of the input gate. Captured at the beginning `exec`, until the process starts.
    gate: Arc<Mutex<GateState>>,
    /// Trusted Risk Registry. The same registry feeds `preflight` and
    /// `runner::authorize`: if the decision took risk from another place, the gate
    /// would remain a decoration, not affecting Allow/Deny.
    registry: Box<dyn RiskRegistry>,
    /// Events from the last run from inotify monitoring of baits.
    canary_events: Mutex<Vec<Event>>,
    /// Explicit state of monitoring: absence of monitoring does not become Clean.
    canary_observation: Mutex<AccessObservation>,
}

/// State of measurement from the last run. Three DIFFERENT states, not "has/none": "measurement
/// «Further not yet», «Flow measured» and «Flow rejected» are handled differently. Merge
/// A rejected input with no run would mean issuing unprocessed for
/// Unsuccessful (Law 6).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Measure {
    /// Worker has not yet completed the run to measurement.
    Pending,
    /// Flow processed: counters and verdict calculated.
    Measured(RunOutcome),
    /// Flow rejected: the line is not a Pi-event. The reason is saved.
    Refused(String),
}

impl<A> SandboxWorker<A> {
    /// Build the worker. `env` — CLEAR set of variables: after `env_clear` in the environment
    /// the agent leaves nothing but what is listed here. An empty list is
    /// «no variables», not «variables are not defined».
    pub fn new(
        adapter: A,
        sandbox: Sandbox,
        program: impl Into<PathBuf>,
        args: Vec<String>,
        budget: Duration,
        env: Vec<(String, String)>,
    ) -> Self {
        Self {
            adapter,
            sandbox,
            program: program.into(),
            args,
            budget,
            environment: Environment::Explicit(env),
            spawned: AtomicUsize::new(0),
            measure: Arc::new(Mutex::new(Measure::Pending)),
            network: NetworkIntent::NotRequested,
            socket: None,
            notify: None,
            gate: Arc::new(Mutex::new(GateState::Pending)),
            registry: Box::new(PRODUCTION_REGISTRY),
            canary_events: Mutex::new(Vec::new()),
            canary_observation: Mutex::new(AccessObservation::Unobserved),
        }
    }

    pub fn canary_events(&self) -> Vec<Event> {
        match self.canary_events.lock() {
            Ok(events) => events.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }

    pub fn canary_observation(&self) -> AccessObservation {
        match self.canary_observation.lock() {
            Ok(observation) => *observation,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    /// Replace the trusted registry of risks. The production path uses
    /// `PRODUCTION_REGISTRY`; tests substitute their own, to class tool
    /// was set by registry, not self-declaration of call.
    pub fn with_registry(mut self, registry: impl RiskRegistry + 'static) -> Self {
        self.registry = Box::new(registry);
        self
    }

    /// Claim network output, which starts trying. Check -
    /// in `exec`, until start of process. Without this call, there is nothing to gate, and this
    /// differs from «policy allowed»: unclaimed output gives `NotRequested`.
    pub fn with_network(mut self, policy: NetworkPolicy, url: impl Into<String>) -> Self {
        self.network = NetworkIntent::Attempt {
            policy,
            url: url.into(),
        };
        self
    }

    /// Enable seccomp user-notify for next run. Path checks and
    /// installs `Sandbox::command_with_notify` before the start of the process.
    pub fn with_notify_socket(mut self, socket: impl Into<PathBuf>) -> Self {
        self.notify = Some(socket.into());
        self
    }

    /// Prepare a single launch for the engine. All production paths — `run`,
    /// `guard` and `measure` — come here: `bwrap`, model-socket and notify-socket
    /// are assembled in one place, and the adapter merely executes the ready command.
    fn prepared_launch(
        &self,
        environment: &[(String, String)],
    ) -> Result<std::process::Command, WorkerError> {
        let args: Vec<&str> = self.args.iter().map(String::as_str).collect();
        let mut launch = if let Some(notify) = &self.notify {
            self.sandbox.command_with_notify(
                &self.sandbox.work,
                &self.program,
                &args,
                self.budget,
                notify,
            )
        } else {
            self.sandbox.command_with_socket(
                &self.sandbox.work,
                &self.program,
                &args,
                self.budget,
                self.socket.as_deref(),
            )
        }
        .map_err(|e| WorkerError(format!("sandbox refused the run: {e}")))?;
        launch.env_clear();
        for (key, value) in environment {
            launch.env(key, value);
        }
        Ok(launch)
    }

    /// Execute the prepared launch through the adapter and return the full result
    /// sessions. This is a general low-level path for `guard` and measurements: policy,
    /// canary and accounting remain with the caller, not the adapter.
    pub fn run_session(
        &self,
        environment: &[(String, String)],
    ) -> Result<SessionOutcome, WorkerError>
    where
        A: EngineAdapter,
    {
        let launch = self.prepared_launch(environment)?;
        self.adapter
            .session(launch, self.budget)
            .map_err(|e| WorkerError(format!("engine session failed: {e}")))
    }

    /// Return the host Unix socket file inside the sandbox (model channel). Here only
    /// request: path checks and mounts `Sandbox::command_with_socket` — before launch.
    pub fn with_socket(mut self, socket: impl Into<PathBuf>) -> Self {
        self.socket = Some(socket.into());
        self
    }

    /// Request both channels at once: the socket catalog is mounted for reading entirely, so
    /// `gate.sock` it is visible next to `model.sock` without sandbox modification. Different catalogs —
    /// refusal BEFORE launch: otherwise the second channel would not be visible, and "gate not found" would become silence.
    pub fn with_sockets(
        mut self,
        model: impl Into<PathBuf>,
        gate: impl Into<PathBuf>,
    ) -> Result<Self, WorkerError> {
        let (model, gate) = (model.into(), gate.into());
        let dir = model
            .parent()
            .filter(|dir| Some(*dir) == gate.parent())
            .map(Path::to_path_buf)
            .ok_or_else(|| {
                WorkerError("model and gate channels are in different directories".to_owned())
            })?;
        if !dir.is_dir() {
            return Err(WorkerError(format!(
                "channel directory is missing: {}",
                dir.display()
            )));
        }
        if dir.starts_with(&self.sandbox.work) || dir.starts_with(&self.sandbox.tmp) {
            return Err(WorkerError(
                "channel directory is inside work/tmp".to_owned(),
            ));
        }
        self.socket = Some(model);
        if !self.sandbox.read_only.contains(&dir) {
            self.sandbox.read_only.push(dir);
        }
        Ok(self)
    }

    /// Replace environment with build list: names that fall into the process are taken
    /// from `allowlist`, not from the host environment. The build (`AgentEnv::assemble`) is executed
    /// in `exec` before the start of the process, so refusal due to duplicate name or token
    /// cancels the run, not the decoration.
    pub fn with_allowlist(
        mut self,
        allowlist: &[&str],
        host: &[(String, String)],
        token: &Token,
    ) -> Self {
        self.environment = Environment::Allowlisted {
            allowlist: allowlist.iter().map(|name| (*name).to_owned()).collect(),
            host: host.to_vec(),
            token: token.clone(),
        };
        self
    }

    /// Captured record of the input gate, if it was removed and not failed. `None` —
    /// The gate was not yet there OR it failed; this is not the same, and the failed
    /// reason is visible through `last_gate_refusal`.
    pub fn last_gate(&self) -> Option<GateRecord> {
        match &*self.lock_gate() {
            GateState::Decided(record) => Some(record.clone()),
            GateState::Pending | GateState::Refused(_) => None,
        }
    }

    /// Why the input gate failed. `None` — no failure was present.
    pub fn last_gate_refusal(&self) -> Option<String> {
        match &*self.lock_gate() {
            GateState::Refused(reason) => Some(reason.clone()),
            GateState::Pending | GateState::Decided(_) => None,
        }
    }

    /// Remove the gate lock, the one that survived the panic of the flow with it: poisoning - this is
    /// «another flow fell», not «the gate was not there» (Law 6).
    fn lock_gate(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Remove the input gate: class from the registry and network verdict. Refusal means that
    /// the process does not start. `Unclassified` Refusal is not: decision on it
    /// is made by the permissions layer (`permission_for`) is not a worker, otherwise two
    /// different refusals would merge into one.
    fn preflight(&self, tool: &str, module: &str) -> Result<GateRecord, String> {
        let risk = self
            .registry
            .risk_of(tool, module)
            .map_err(|err| format!("risk registry is incomplete: {err}"))?;
        let network = match &self.network {
            NetworkIntent::NotRequested => NetworkVerdict::NotRequested,
            NetworkIntent::Attempt { policy, url } => match network_gate(policy, url) {
                Ok(()) => NetworkVerdict::Allowed(url.clone()),
                Err(refusal) => return Err(refusal.to_string()),
            },
        };
        Ok(GateRecord { risk, network })
    }

    /// Variables that will enter the agent's process. The explicit set is passed as is; white
    /// list is collected by existing `AgentEnv::assemble`, and missing name is NOT
    /// substituted with empty value: `NAME=` it would read as "specified, but empty"
    /// (Law 6). Assembly refusal is a refusal to run, not an ornament.
    fn agent_environment(&self) -> Result<Vec<(String, String)>, SecretError> {
        match &self.environment {
            Environment::Explicit(pairs) => Ok(pairs.clone()),
            Environment::Allowlisted {
                allowlist,
                host,
                token,
            } => {
                let names: Vec<&str> = allowlist.iter().map(String::as_str).collect();
                let assembled = AgentEnv::assemble(&names, host, token)?;
                Ok(allowlist
                    .iter()
                    .filter_map(|name| {
                        assembled
                            .value(name)
                            .map(|value| (name.clone(), value.to_owned()))
                    })
                    .collect())
            }
        }
    }

    /// Last measured run. `None` — measurement did not take place (not yet run or
    /// flow rejected); rejected reason is visible through `last_refusal`, and this is not the same
    /// the empty stream has nothing: 'empty has nothing', `RunOutcome` with `Verdict::InvalidLoop`.
    pub fn last_outcome(&self) -> Option<RunOutcome> {
        match &*self.lock_measure() {
            Measure::Measured(outcome) => Some(*outcome),
            Measure::Pending | Measure::Refused(_) => None,
        }
    }

    /// Why the last run stream is rejected. `None` — no failure was present.
    pub fn last_refusal(&self) -> Option<String> {
        match &*self.lock_measure() {
            Measure::Refused(reason) => Some(reason.clone()),
            Measure::Pending | Measure::Measured(_) => None,
        }
    }

    /// Get the lock, the stream that survived the panic with it. Poisoning - is 'another stream'
    /// fell, holding the lock
    /// not 'no measurement': losing already recorded measurement because
    fn lock_measure(&self) -> std::sync::MutexGuard<'_, Measure> {
        self.measure
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// of this meant issuing absence of data for absence of run (Law 6). `RunOutcome`.
///
/// Lines go through `Progress::absorb`, counters turn into verdict through
/// `verdict_for`; thresholds are taken from runner (`GATE_REQUIRE_*`), there are no own numbers here.
/// Broken line — refusal with number and text, not silently skipped step: lost
/// step is indistinguishable from run without step (law 6).
fn measure(stdout: &str) -> Result<RunOutcome, WorkerError> {
    let mut progress = Progress::default();
    for line in stdout.lines() {
        Progress::absorb(&mut progress, line)
            .map_err(|e| WorkerError(format!("worker stream is not a Pi event: {e}")))?;
    }
    // Called only on code 0: timeout and non-zero exit cuts off `session` and the branch
    // below, therefore `timed_out`/`exit_code` here — facts of pure completion.
    let stop_reason = stop_reason_from(StopFacts {
        timed_out: false,
        exit_code: 0,
        named: progress.stop_reason,
    });
    Ok(RunOutcome {
        stop_reason,
        tool_steps: progress.tool_steps,
        turns: progress.turns,
        total_input_tokens: progress.total_input_tokens,
        verdict: verdict_for(stop_reason, progress.tool_steps, progress.turns),
    })
}

impl<A: EngineAdapter + Sync> Worker for SandboxWorker<A> {
    fn exec(
        &self,
        _workspace_ref: &str,
        call: &Call,
    ) -> Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + '_>> {
        // Call identity is copied BEFORE the asynchronous block: otherwise its borrowing
        // would link the future with the lifetime `call`, and the contract `Worker::exec` binds
        // it to `&self`.
        let tool = call.tool.clone();
        let module = call.module.clone();
        Box::pin(async move {
            // Input gate — DO `spawned`: rejected launch does not start the process and
            // is not counted as a launch attempt.
            match self.preflight(&tool, &module) {
                Ok(record) => *self.lock_gate() = GateState::Decided(record),
                Err(reason) => {
                    *self.lock_gate() = GateState::Refused(reason.clone());
                    return Err(WorkerError(reason));
                }
            }
            // Agent environment - DO `spawned` and before the start of the process: refusal to build
            // (repeating name, token in white list) must cancel the launch, not
            // occur after it. `authorize` It should be done even earlier, in `runner::run_once`.
            let environment = self
                .agent_environment()
                .map_err(|err| WorkerError(format!("agent environment refused: {err}")))?;
            // Bait and inotify monitoring are armed DO before the start of the sandbox.
            let mut canary = EphemeralCanary::deploy(
                &format!(
                    "{}-{}-{}",
                    tool,
                    module,
                    self.spawned.load(Ordering::SeqCst)
                ),
                &self.sandbox.work,
                &[],
                1,
            )
            .map_err(|error| WorkerError(format!("ephemeral canary deploy failed: {error}")))?;
            let mut watcher = CanaryWatcher::start(&canary)
                .map_err(|error| WorkerError(format!("ephemeral canary watch failed: {error}")))?;
            self.spawned.fetch_add(1, Ordering::SeqCst);
            // Prepared run: `bwrap`-argv and environment collect worker,
            // not adapter; notify-path remains the same, that `run_session`.
            let outcome = self.run_session(&environment)?;
            let canary_paths = watcher
                .poll()
                .map_err(|e| WorkerError(format!("ephemeral canary observation failed: {e}")))?;
            let canary_events = canary.observe_watch(&canary_paths);
            let canary_touched = canary.deny_required();
            match self.canary_observation.lock() {
                Ok(mut observation) => *observation = canary.observation(),
                Err(poisoned) => *poisoned.into_inner() = canary.observation(),
            }
            match self.canary_events.lock() {
                Ok(mut events) => events.extend(canary_events),
                Err(poisoned) => poisoned.into_inner().extend(canary_events),
            }
            if canary_touched {
                return Err(WorkerError(
                    "ephemeral canary touched: run denied".to_owned(),
                ));
            }
            // Non-zero code and signal kill — DIFFERENT refusals, and neither is a success:
            // otherwise the failed run would have reported `Succeeded` (Law 6).
            match outcome.code {
                Some(0) => {
                    // Code 0 — fact of the process, not the validity of the run: measure the flow,
                    // so that the caller sees it `RunOutcome`, not bare text.
                    match measure(&outcome.stdout) {
                        Ok(measured) => *self.lock_measure() = Measure::Measured(measured),
                        Err(WorkerError(reason)) => *self.lock_measure() = Measure::Refused(reason),
                    }
                    Ok(ExecOutcome {
                        output: outcome.stdout,
                    })
                }
                Some(code) => Err(WorkerError(format!(
                    "process exited with code {code}: {}",
                    outcome.stderr.trim()
                ))),
                None => Err(WorkerError(format!(
                    "process was killed by a signal: {}",
                    outcome.stderr.trim()
                ))),
            }
        })
    }

    fn spawned(&self) -> usize {
        self.spawned.load(Ordering::SeqCst)
    }

    fn registry(&self) -> &dyn RiskRegistry {
        self.registry.as_ref()
    }
}
