#![forbid(unsafe_code)]
//! Library `stellwerk-cli` — public interface for tests and plugins.
//! BINARY-01: binary `stellwerk` lies in main.rs; this wrapper makes
//! `tui` it visible for integration tests. The binary does not reuse
//! the library — it has its own module `mod tui` loads, but both point to
//! one file (`src/tui.rs`)], so the code is duplicated only at the level
//! `mod`/`pub mod` directives. This is an architectural choice: `lib.rs` does not pull
//! `main.rs`-dependencies (clap, stellwerk-registry), and the common code —
//! `run_task`, `RunResult`, auxiliary functions — live here.

pub mod api;
pub mod build_runner;
pub mod completions;
pub mod guard;
pub mod host_model;
pub mod key;
pub mod plan;
pub mod planner_host;
pub mod run_registry;
pub mod tui;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use stellwerk_core::contract::{
    CommitSha, DataClass, ModelBinding, PolicyDigest, PolicyLevel, RecipeDigest, RetentionClass,
    RiskClass,
};
use stellwerk_gateway::gate::CallRequest;
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::evidence::{
    evidence_status, model_claim, tool_attestation, EvidenceEntry, EvidenceLedger,
};
use stellwerk_task::ledger_sqlite::SqliteEvidenceLedger;
use stellwerk_task::m5::gate_channel::{AllowBasis, GateChannel, GatePolicy, PolicyVerdict};
use stellwerk_task::m5::sandbox_bwrap::{default_system_read_only_paths, Sandbox};
use stellwerk_task::m5::session_identity::{
    Adjudication, CodemodeState, SessionDescription, ToolSet,
};
use stellwerk_task::m5::FixtureEngine;
use stellwerk_task::orchestrator::{pi_transport_args, SandboxWorker, StaticRegistry, ToolEntry};
use stellwerk_task::runner::{run_once_signed, Call, CallAttempt, CallVerdict, Verdict, Worker};
use stellwerk_task::taskfile::TaskFile;

use crate::build_runner::{copy_workspace, serve_gate_until_stopped_logged, wake};
use crate::host_model::{HostModel, ModelConfig};
use crate::run_registry::{RunId, RunPaths, RunRegistry, RunState};

/// Registry of CLI-progones. Engine — Pi by profile `pi`;
/// risk class
const CLI_AGENT_TOOLS: &[ToolEntry] = &[ToolEntry {
    module: "stellwerk-cli",
    tool: "pi",
    class: RiskClass::R0,
}];

/// Module, under which the gate sees the CLI-run tools. Separate from
/// `CLI_AGENT_TOOLS` registry: registry handles the incoming call `pi`,
/// tools inside the session.
const CLI_GATE_MODULE: &str = "stellwerk-cli";

/// Risk table for CLI gate: reading — R0, file editing — R1, shell — R5.
/// Class is defined here, not in the frame: the agent is not entitled to call itself safe.
const CLI_GATE_TOOLS: &[ToolEntry] = &[
    ToolEntry {
        module: CLI_GATE_MODULE,
        tool: "read",
        class: RiskClass::R0,
    },
    ToolEntry {
        module: CLI_GATE_MODULE,
        tool: "edit",
        class: RiskClass::R1,
    },
    ToolEntry {
        module: CLI_GATE_MODULE,
        tool: "write",
        class: RiskClass::R1,
    },
    ToolEntry {
        module: CLI_GATE_MODULE,
        tool: "bash",
        class: RiskClass::R5,
    },
];

/// What is proposed by the model. The gate set is broader: `bash` held for resolution,
/// not hidden.
const CLI_GATE_OFFERED: &[&str] = &["read", "edit", "write"];

/// What the session holds: exhaustive list, not a list of prohibitions.
const CLI_GATE_HELD: &[&str] = &["read", "bash", "edit", "write"];

const PI_BIN: &str = "PI_BIN";
const PI_EXTENSION: &str = "STELLWERK_PI_EXTENSION";

/// Find Pi: `PI_BIN`, then `$HOME/.pi/agent/bin/pi` — the same rules as
/// `plan.rs::pi_program`. Absence of the file — named `MissingEngine`, not a fixture.
pub(crate) fn pi_program() -> Result<PathBuf, String> {
    let candidate = match std::env::var_os(PI_BIN) {
        Some(path) => PathBuf::from(path),
        None => {
            let home = std::env::var_os("HOME").ok_or_else(|| {
                format!("MissingEngine: neither {PI_BIN} nor HOME is set, so Pi cannot be located")
            })?;
            PathBuf::from(home).join(".pi/agent/bin/pi")
        }
    };
    if candidate.is_file() {
        Ok(candidate)
    } else {
        Err(format!(
            "MissingEngine: Pi program `{}` does not exist (set {PI_BIN} or install Pi under $HOME/.pi/agent/bin/pi)",
            candidate.display()
        ))
    }
}

/// Path to Stellwerk transport. Without extension Pi is not connected to the model channel,
/// Therefore, absence is named as a refusal, not a default run.
fn pi_extension() -> Result<PathBuf, String> {
    let path = std::env::var_os(PI_EXTENSION)
        .map(PathBuf::from)
        .ok_or_else(|| {
            format!(
                "MissingPiExtension: {PI_EXTENSION} is not set (path to stellwerk_transport.ts)"
            )
        })?;
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!(
            "MissingPiExtension: `{}` is not a file",
            path.display()
        ))
    }
}

static UNIQUE_SEQ: AtomicU64 = AtomicU64::new(0);

/// The result of the run task, passed from `run_task` the calling side.
pub struct RunResult {
    pub run_id: String,
    pub log_path: Option<PathBuf>,
    pub verdict: String,
    pub receipt_id: String,
    pub store_path: PathBuf,
    pub ledger_path: PathBuf,
    pub gate: String,
    pub risk: String,
    /// Number of served model runs. Zero means no runs were served, and this is not the same as a refusal.
    pub model_turns: usize,
    /// Number of served gate requests. Zero means no one requested, and this is visible as zero.
    pub gate_requests: usize,
}

/// A run's registration and lifecycle. `Drop` marks a run Failed if some early
/// `?` returned before the explicit finish; it does not overwrite Cancelling or
/// Cancelled, because cancellation owns those states.
struct RunSession {
    registry: RunRegistry,
    run_id: RunId,
    paths: RunPaths,
    task_id: String,
    detached: bool,
    finished: Cell<bool>,
}

impl RunSession {
    fn new(task_id: &str) -> Result<Self, String> {
        let registry = RunRegistry::open_default().map_err(|e| e.to_string())?;
        let run_id = RunId::generate();
        let run_root = unique_temp_path("run", "")?;
        let paths = RunPaths::create(run_root).map_err(|e| e.to_string())?;
        registry
            .insert_starting(&run_id, task_id, &paths, "bwrap")
            .map_err(|e| e.to_string())?;
        let session = Self {
            registry,
            run_id,
            paths,
            task_id: task_id.to_owned(),
            detached: false,
            finished: Cell::new(false),
        };
        session
            .registry
            .register_self(&session.run_id)
            .map_err(|e| e.to_string())?;
        Ok(session)
    }

    fn adopt(run_id: &str, run_root: &Path) -> Result<Self, String> {
        let registry = RunRegistry::open_default().map_err(|e| e.to_string())?;
        let run_id = RunId::parse(run_id).map_err(|e| e.to_string())?;
        let record = registry
            .get(&run_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("RunNotFound: `{run_id}`"))?;
        let expected = run_root
            .canonicalize()
            .map_err(|e| format!("run root `{}`: {e}", run_root.display()))?;
        let actual = record.paths.run_root.canonicalize().map_err(|e| {
            format!(
                "recorded run root `{}`: {e}",
                record.paths.run_root.display()
            )
        })?;
        if expected != actual {
            return Err(format!(
                "RunRootMismatch: `{}` is not `{}`",
                run_root.display(),
                record.paths.run_root.display()
            ));
        }
        if record.state != RunState::Starting {
            return Err(format!(
                "RunNotStarting: `{run_id}` is {}",
                match record.state {
                    RunState::Running => "Running",
                    RunState::Cancelling => "Cancelling",
                    RunState::Cancelled => "Cancelled",
                    RunState::Exited => "Exited",
                    RunState::Failed => "Failed",
                    RunState::Lost => "Lost",
                    RunState::Starting => "Starting",
                }
            ));
        }
        Ok(Self {
            registry,
            run_id,
            paths: record.paths,
            task_id: record.task_id,
            detached: true,
            finished: Cell::new(false),
        })
    }

    fn mark_running(&self) -> Result<(), String> {
        self.registry
            .mark_running(&self.run_id, &self.paths.receipt_store, &self.paths.ledger)
            .map_err(|e| e.to_string())
    }

    fn finish(&self, state: RunState, exit_code: Option<i32>, detail: Option<&str>) {
        if self.finished.replace(true) {
            return;
        }
        if let Err(error) = self
            .registry
            .mark_terminal(&self.run_id, state, exit_code, detail)
        {
            eprintln!("run registry: {error}");
        }
        if let Err(error) = self.registry.cleanup(&self.run_id) {
            eprintln!("run cleanup: {error}");
        }
    }
}

impl Drop for RunSession {
    fn drop(&mut self) {
        if !self.finished.get() {
            self.finish(
                RunState::Failed,
                None,
                Some("run returned before reaching a terminal state"),
            );
        }
    }
}

fn missing_binding(detail: impl std::fmt::Display) -> String {
    format!("MissingAttestationBinding: commit_sha {detail}")
}

fn missing_workspace(detail: impl std::fmt::Display) -> String {
    format!("MissingWorkspace: {detail}")
}

fn sha256_hex(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

/// Production-attestation bindings: recipe, policy, and commit.
/// All three are required: certification without any of them is not bound, but only
/// lists two of three.
struct AttestationBindings {
    recipe_digest: RecipeDigest,
    policy_digest: PolicyDigest,
    commit_sha: CommitSha,
}

/// Where does the certification binding come from. Production run is bound to git commit
/// git, while demo is bound to SHA-256 of built-in fixture: demo must work outside git.
#[derive(Clone, Copy)]
enum CommitBinding<'a> {
    Git,
    DemoFixture(&'a str),
}

impl AttestationBindings {
    fn resolve(
        program: &Path,
        args: &[String],
        binding: CommitBinding<'_>,
    ) -> Result<Self, String> {
        let recipe = std::iter::once(program.display().to_string())
            .chain(args.iter().cloned())
            .collect::<Vec<_>>()
            .join("\0");
        let commit_sha = match binding {
            CommitBinding::Git => CommitSha(read_commit_sha(&git_root()?)?),
            CommitBinding::DemoFixture(digest) => CommitSha(format!("demo:{digest}")),
        };
        Ok(Self {
            recipe_digest: RecipeDigest(sha256_hex(&recipe)),
            policy_digest: PolicyDigest(sha256_hex("stellwerk-cli|pi|R0|L2Contributor")),
            commit_sha,
        })
    }
}

fn is_commit_sha(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

const GIT_ANCESTOR_LIMIT: usize = 16;

/// The closest parent cwd containing `.git`: cwd may be in a subdirectory
/// working tree, and require `.git` exactly in it would be to refuse
/// legitimate run. Search is limited to avoid depending on the entire FS.
fn git_root() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir()
        .map_err(|e| missing_binding(format!("needs a working directory: {e}")))?;
    git_root_from(&cwd)
}

fn git_root_from(cwd: &Path) -> Result<PathBuf, String> {
    let mut current = Some(cwd);
    for _ in 0..GIT_ANCESTOR_LIMIT {
        let Some(dir) = current else { break };
        if dir.join(".git").exists() {
            return Ok(dir.to_path_buf());
        }
        current = dir.parent();
    }
    Err(missing_binding(format!(
        "has no `.git` in the first {GIT_ANCESTOR_LIMIT} ancestors of `{}`",
        cwd.display()
    )))
}

/// SHA of the working tree commit. `.git` may be a directory, a file-pointer
/// (worktree) or be absent; `commondir` Moves links to the common catalog.
/// Any ambiguity — named refusal: fabricated SHA would be bound
/// To a foreign commit's certificate.
fn read_commit_sha(root: &Path) -> Result<String, String> {
    let dot_git = root.join(".git");
    let gitdir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let pointer = std::fs::read_to_string(&dot_git)
            .map_err(|e| missing_binding(format!("`{}` is unreadable: {e}", dot_git.display())))?;
        let target = pointer
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("gitdir: "))
            .ok_or_else(|| {
                missing_binding(format!(
                    "`{}` is not a `gitdir: <path>` pointer",
                    dot_git.display()
                ))
            })?
            .trim();
        let path = PathBuf::from(target);
        if path.is_absolute() {
            path
        } else {
            root.join(path)
        }
    } else {
        return Err(missing_binding(format!(
            "`{}` is neither a directory nor a file",
            dot_git.display()
        )));
    };

    let head_path = gitdir.join("HEAD");
    let head = std::fs::read_to_string(&head_path).map_err(|e| {
        missing_binding(format!("HEAD `{}` is unreadable: {e}", head_path.display()))
    })?;
    let head = head.trim();
    let Some(refname) = head.strip_prefix("ref: ") else {
        if is_commit_sha(head) {
            return Ok(head.to_owned());
        }
        return Err(missing_binding(format!(
            "HEAD `{}` is neither a ref nor a commit",
            head_path.display()
        )));
    };
    let refname = refname.trim();

    let common = gitdir.join("commondir");
    let refroot = if common.exists() {
        let text = std::fs::read_to_string(&common).map_err(|e| {
            missing_binding(format!(
                "commondir `{}` is unreadable: {e}",
                common.display()
            ))
        })?;
        let line = text.lines().next().unwrap_or("").trim();
        if line.is_empty() {
            return Err(missing_binding(format!(
                "commondir `{}` is empty",
                common.display()
            )));
        }
        let path = PathBuf::from(line);
        if path.is_absolute() {
            path
        } else {
            gitdir.join(path)
        }
    } else {
        gitdir.clone()
    };

    let ref_path = refroot.join(refname);
    if let Ok(value) = std::fs::read_to_string(&ref_path) {
        let value = value.trim();
        if is_commit_sha(value) {
            return Ok(value.to_owned());
        }
        return Err(missing_binding(format!(
            "ref `{}` holds `{value}`, not a 40-hex commit",
            ref_path.display()
        )));
    }

    let packed_path = refroot.join("packed-refs");
    let packed = std::fs::read_to_string(&packed_path).map_err(|e| {
        missing_binding(format!(
            "ref `{refname}` is absent from `{}` and `{}` is unreadable: {e}",
            ref_path.display(),
            packed_path.display()
        ))
    })?;
    for line in packed.lines() {
        if line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        if let Some((sha, name)) = line.split_once(' ') {
            if name == refname && is_commit_sha(sha) {
                return Ok(sha.to_owned());
            }
        }
    }
    Err(missing_binding(format!(
        "ref `{refname}` is absent from `{}` and `{}`",
        ref_path.display(),
        packed_path.display()
    )))
}

struct AttestationInput<'a> {
    task_id: &'a str,
    id: &'a str,
    command: &'a str,
    result_hash: &'a str,
    ts: &'a str,
}

/// `ToolAttestation` With bindings. Constructor `tool_attestation` remains
/// The only place of form writing, therefore EvidenceEntry here is not collected
/// Redo — only supplemented with required fields.
fn bound_attestation(input: AttestationInput<'_>, bindings: &AttestationBindings) -> EvidenceEntry {
    let mut entry = tool_attestation(
        input.task_id,
        input.id,
        input.command,
        input.result_hash,
        input.ts,
    );
    entry.recipe_digest = Some(bindings.recipe_digest.clone());
    entry.policy_digest = Some(bindings.policy_digest.clone());
    entry.commit_sha = Some(bindings.commit_sha.clone());
    entry
}

/// The only path of execution for Run and Plan-Build.
///
/// The decision is rendered `run_once`, that is `authorize` by the trusted worker registry;
/// A receipt is written for each call, including a refusal. The absence of a receipt therefore means
/// «there was no authorization», not «it went without comments».
pub(crate) async fn execute(
    attempt: &CallAttempt,
    worker: &dyn Worker,
    store: &SqliteStore,
) -> Result<CallVerdict, String> {
    let local = crate::key::ensure_local_signing_key()
        .map_err(|err| format!("receipt signing key unavailable: {err}"))?;
    run_once_signed(attempt, worker, store, Some(&local.key))
        .await
        .map_err(|e| e.0)
}

/// Policy of the CLI run gate. `request_for` Returns `Some` always: unknown
/// tool is `Unclassified` (separate state), not "no one asked"
pub struct CliPolicy {
    pub model: ModelBinding,
}

impl CliPolicy {
    fn request(&self, call: &Adjudication) -> CallRequest {
        let risk = CLI_GATE_TOOLS
            .iter()
            .find(|entry| entry.tool == call.tool && entry.module == CLI_GATE_MODULE)
            .map_or(ToolRisk::Unclassified, |entry| {
                ToolRisk::Classified(entry.class)
            });
        CallRequest {
            tool: call.tool.clone(),
            module: CLI_GATE_MODULE.to_owned(),
            risk,
            caller: PolicyLevel::L2Contributor,
            data: DataClass::Public,
            model: self.model.clone(),
            // Ask someone: the run is not interactive, and `Ask` would be resolution
            // on the fact of waiting.
            interactive: false,
        }
    }
}

impl GatePolicy for CliPolicy {
    fn request_for(&self, call: &Adjudication) -> Option<CallRequest> {
        Some(self.request(call))
    }

    fn decide_call(&self, call: &Adjudication, _path: Option<&str>) -> PolicyVerdict {
        PolicyVerdict::Evaluated {
            request: self.request(call),
            basis: AllowBasis::RiskTable,
        }
    }
}

/// The tree of the task. Absolute `workspace_ref` is taken as is,
/// relative - from the task file directory, not from the process cwd: cwd defines
/// the caller, and it should not change the meaning of the task. Absence of directory - named
/// refusal, not empty `work`.
fn resolve_workspace(task_path: &Path, workspace_ref: &str) -> Result<PathBuf, String> {
    let named = Path::new(workspace_ref);
    let resolved = if named.is_absolute() {
        named.to_path_buf()
    } else {
        let parent = task_path.parent().ok_or_else(|| {
            missing_workspace(format!(
                "task `{}` has no parent directory",
                task_path.display()
            ))
        })?;
        parent.join(named)
    };
    if !resolved.is_dir() {
        return Err(missing_workspace(format!(
            "`{}` (from task `{}`) is not a directory",
            resolved.display(),
            task_path.display()
        )));
    }
    Ok(resolved)
}

#[derive(Debug, Clone, Default)]
pub struct RunBackendOptions {
    pub base_url: Option<String>,
    pub token_file: Option<PathBuf>,
}

impl RunBackendOptions {
    fn model_config(&self) -> Result<ModelConfig, String> {
        ModelConfig::from_options(self.base_url.as_deref(), None, self.token_file.as_deref())
            .map_err(|e| e.to_string())
    }
}

pub fn run_task(path: &Path) -> Result<RunResult, String> {
    run_task_with_backend(path, &RunBackendOptions::default())
}

pub fn run_task_with_backend(
    path: &Path,
    backend: &RunBackendOptions,
) -> Result<RunResult, String> {
    let config = backend.model_config()?;
    let pi = pi_program()?;
    let extension = pi_extension()?;
    run_task_with(path, config, &pi, &extension)
}

/// G0 gate: run the full local path with the repository's fixture Pi.
///
/// The fixture emits the same Pi events the real runner consumes and ignores
/// the model transport. The demo therefore needs neither the operator's Pi
/// installation nor a token file; it creates a private dummy token, a task, and
/// a workspace under a fresh temporary root. Its attestation binding names the
/// built-in fixture digest, so the demo also runs outside any git checkout.
pub fn run_demo() -> Result<(RunResult, stellwerk_task::receipt::VerifyReport), String> {
    use std::os::unix::fs::PermissionsExt;

    let root = unique_temp_path("demo", "")?;
    std::fs::create_dir_all(&root)
        .map_err(|e| format!("create demo root `{}`: {e}", root.display()))?;
    let workspace = root.join("ws");
    std::fs::create_dir_all(&workspace)
        .map_err(|e| format!("create demo workspace `{}`: {e}", workspace.display()))?;
    std::fs::write(workspace.join("README.md"), "stellwerk demo workspace\n")
        .map_err(|e| format!("write demo workspace: {e}"))?;

    let task_id = format!("g0-demo-{}", std::process::id());
    let task_path = root.join("demo.toml");
    let task = format!(
        "[task]\nid = \"{task_id}\"\ngoal = \"echo hello\"\nworkspace_ref = \"ws\"\nmodel_ref = \"m-demo\"\npacket = \"G0/demo\"\nprofile = \"pi\"\nevidence_policy = \"tool_attestation\"\n\n[task.limits]\nmax_files = 1\nmax_diff_lines = 10\ntimeout_seconds = 30\nmax_retries = 0\ncontext_budget_tokens = 1000\ndata_class = \"internal\"\n"
    );
    std::fs::write(&task_path, task)
        .map_err(|e| format!("write demo task `{}`: {e}", task_path.display()))?;

    let fixture = include_str!("../examples/pi-fixture.sh");
    let fixture_digest = sha256_hex(fixture);
    let pi = root.join("pi-fixture");
    std::fs::write(&pi, fixture).map_err(|e| format!("write demo Pi: {e}"))?;
    let mut mode = std::fs::metadata(&pi)
        .map_err(|e| format!("demo Pi metadata: {e}"))?
        .permissions();
    mode.set_mode(0o755);
    std::fs::set_permissions(&pi, mode).map_err(|e| format!("demo Pi executable: {e}"))?;

    let extension = root.join("stellwerk_transport.ts");
    std::fs::write(
        &extension,
        "// Fixture Pi ignores the transport; this file only satisfies the argv binding.\n",
    )
    .map_err(|e| format!("write demo extension: {e}"))?;
    let token = root.join("model.token");
    std::fs::write(&token, "demo-token\n").map_err(|e| format!("write demo token: {e}"))?;

    let config = ModelConfig::with_token_path("http://127.0.0.1:9/v1", "test-model", &token)
        .map_err(|e| e.to_string())?;
    let result = run_task_with_session(
        &task_path,
        config,
        &pi,
        &extension,
        None,
        CommitBinding::DemoFixture(&fixture_digest),
    )?;
    let runtime = tokio::runtime::Runtime::new().map_err(|e| format!("demo runtime: {e}"))?;
    let report = runtime.block_on(stellwerk_task::receipt::verify_path(
        &result.store_path,
        &task_id,
    ))?;
    Ok((result, report))
}

pub fn run_task_with(
    path: &Path,
    config: ModelConfig,
    pi: &Path,
    extension: &Path,
) -> Result<RunResult, String> {
    run_task_with_session(path, config, pi, extension, None, CommitBinding::Git)
}

pub fn run_task_detached(path: &Path, run_id: &str, run_root: &Path) -> Result<RunResult, String> {
    run_task_detached_with_backend(path, run_id, run_root, &RunBackendOptions::default())
}

pub fn run_task_detached_with_backend(
    path: &Path,
    run_id: &str,
    run_root: &Path,
    backend: &RunBackendOptions,
) -> Result<RunResult, String> {
    let session = RunSession::adopt(run_id, run_root)?;
    let config = backend.model_config()?;
    let pi = pi_program()?;
    let extension = pi_extension()?;
    run_task_with_session(
        path,
        config,
        &pi,
        &extension,
        Some(session),
        CommitBinding::Git,
    )
}

pub struct DetachedRun {
    pub run_id: String,
    pub log_path: PathBuf,
}

pub fn spawn_detached_run(path: &Path) -> Result<DetachedRun, String> {
    spawn_detached_run_with_backend(path, &RunBackendOptions::default())
}

pub fn spawn_detached_run_with_backend(
    path: &Path,
    backend: &RunBackendOptions,
) -> Result<DetachedRun, String> {
    let registry_dir = run_registry::default_registry_dir().map_err(|e| e.to_string())?;
    spawn_detached_run_in_registry(path, &registry_dir, backend)
}

/// Spawn a detached run against an explicit run registry directory.
///
/// The child process receives the same directory in `STELLWERK_RUN_DIR`, so it adopts
/// the run from the registry the parent wrote to.
pub fn spawn_detached_run_in_registry(
    path: &Path,
    registry_dir: &Path,
    backend: &RunBackendOptions,
) -> Result<DetachedRun, String> {
    let task_file =
        TaskFile::load(path).map_err(|e| format!("task file `{}`: {e}", path.display()))?;
    let task_id = task_file.spec.id.clone();
    let registry = RunRegistry::open(registry_dir).map_err(|e| e.to_string())?;
    let run_id = RunId::generate();
    let run_root = unique_temp_path("run", "")?;
    let paths = RunPaths::create(run_root).map_err(|e| e.to_string())?;
    let program =
        std::env::current_exe().map_err(|e| format!("current executable for detached run: {e}"))?;
    let mut command = std::process::Command::new(program);
    command.env("STELLWERK_RUN_DIR", registry_dir);
    command.arg("run").arg("--run-id").arg(run_id.as_str());
    if let Some(base_url) = &backend.base_url {
        command.arg("--base-url").arg(base_url);
    }
    if let Some(token_file) = &backend.token_file {
        command.arg("--token-file").arg(token_file);
    }
    command.arg("--run-root").arg(&paths.run_root).arg(path);
    registry
        .spawn_detached(&run_id, &task_id, &paths, &mut command)
        .map_err(|e| e.to_string())?;
    Ok(DetachedRun {
        run_id: run_id.to_string(),
        log_path: paths.log,
    })
}

fn run_task_with_session(
    path: &Path,
    config: ModelConfig,
    pi: &Path,
    extension: &Path,
    existing: Option<RunSession>,
    commit_binding: CommitBinding<'_>,
) -> Result<RunResult, String> {
    let task_file =
        TaskFile::load(path).map_err(|e| format!("task file `{}`: {e}", path.display()))?;
    let program = pi
        .to_str()
        .ok_or_else(|| format!("MissingEngine: program path {} is not UTF-8", pi.display()))?;
    let resolved = task_file.resolve(program);
    let resolved = resolved.map_err(|e| format!("task file `{}`: {e}", path.display()))?;
    let spec = task_file
        .into_spec()
        .map_err(|e| format!("task file `{}`: {e}", path.display()))?;

    let session = match existing {
        Some(session) => session,
        None => RunSession::new(&spec.id)?,
    };
    if session.task_id != spec.id {
        return Err(format!(
            "RunTaskMismatch: run belongs to task `{}`, not `{}`",
            session.task_id, spec.id
        ));
    }
    let paths = session.paths.clone();

    let window = Duration::from_secs(spec.limits.timeout_seconds);
    let db_path = paths.receipt_store.clone();
    let store = SqliteStore::open(&db_path)
        .map_err(|e| format!("open store `{}`: {e}", db_path.display()))?;

    let ledger_path = paths.ledger.clone();
    let mut ledger = SqliteEvidenceLedger::open(&ledger_path)
        .map_err(|e| format!("open evidence ledger `{}`: {e}", ledger_path.display()))?;

    let args = pi_transport_args(extension, CLI_GATE_OFFERED);
    let bindings = AttestationBindings::resolve(pi, &args, commit_binding).inspect_err(|_| {
        eprintln!("ledger={}", ledger_path.display());
    })?;

    let work = paths.workspace.clone();
    let tmp = paths.tmp.clone();
    let sock = paths.socket_dir.clone();
    let home = work.join("home");
    for dir in [&work, &tmp, &sock, &home] {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    // Copy of the DO worker build tree: the sandbox starts with the task tree, not with
    // empty `work`, which would look like «agent has nothing to read».
    let workspace = resolve_workspace(path, &spec.workspace_ref)?;
    copy_workspace(&workspace, &work).map_err(|e| {
        missing_workspace(format!("`{}` cannot be copied: {e}", workspace.display()))
    })?;

    let mut read_only: Vec<PathBuf> = default_system_read_only_paths();
    if let Some(bin) = pi.parent().filter(|p| !p.as_os_str().is_empty()) {
        read_only.push(bin.to_path_buf());
        if let Some(install) = bin.parent().map(|agent| agent.join("install")) {
            if install.is_dir() {
                read_only.push(install);
            }
        }
    }
    if let Some(dir) = extension.parent().filter(|p| !p.as_os_str().is_empty()) {
        read_only.push(dir.to_path_buf());
    }

    let host = HostModel::prepare(config, &sock, std::slice::from_ref(&work))
        .map_err(|e| e.to_string())?;
    let gate = GateChannel::bind(&sock).map_err(|e| e.to_string())?;
    let held = SessionDescription::new(
        &spec.id,
        &work,
        ToolSet::listed(CLI_GATE_HELD).map_err(|e| e.to_string())?,
        window,
        CodemodeState::AbsentAfterConfigLoad,
    )
    .map_err(|e| e.to_string())?;
    let model = ModelBinding {
        id: spec.model_ref.clone(),
        provider: "local".to_string(),
        model_id: "pi".to_string(),
        data_class: spec.limits.data_class,
        retention: RetentionClass::FirstParty,
        context_window: 1_000,
        max_output: 1_000,
        budget_tokens_per_task: 1_000,
    };
    let policy = CliPolicy {
        model: model.clone(),
    };

    let sandbox = Sandbox {
        work: work.clone(),
        tmp: tmp.clone(),
        read_only,
        window,
    };

    let worker = SandboxWorker::new(
        FixtureEngine::new(pi.to_path_buf()),
        sandbox,
        resolved.program(),
        args.clone(),
        window,
        vec![
            ("HOME".to_string(), home.display().to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("TMPDIR".to_string(), tmp.display().to_string()),
            (
                "STELLWERK_MODEL_SOCK".to_string(),
                host.socket().display().to_string(),
            ),
            (
                "STELLWERK_GATE_SOCK".to_string(),
                gate.socket().display().to_string(),
            ),
        ],
    )
    .with_sockets(host.socket(), gate.socket())
    .map_err(|e| e.to_string())?
    .with_registry(StaticRegistry(CLI_AGENT_TOOLS));

    let attempt = CallAttempt {
        task_id: spec.id.clone(),
        call: Call {
            tool: "pi".to_string(),
            module: "stellwerk-cli".to_string(),
            risk: ToolRisk::Classified(RiskClass::R0),
            data: spec.limits.data_class,
            model: model.clone(),
            interactive: false,
        },
        caller: PolicyLevel::L2Contributor,
        workspace_ref: spec.workspace_ref.clone(),
    };

    session.mark_running()?;

    let runtime = tokio::runtime::Runtime::new().map_err(|e| format!("tokio runtime: {e}"))?;
    let stop = AtomicBool::new(false);
    let (outcome, model_turns, gate_requests) = std::thread::scope(|scope| {
        let model_thread = scope.spawn(|| host.serve_until_stopped(&stop));
        let gate_thread =
            scope.spawn(|| serve_gate_until_stopped_logged(&gate, &held, &policy, &stop, &work));
        let outcome = runtime.block_on(execute(&attempt, &worker, &store));
        // Stop and wake-up — BEFORE result parsing: authorization refusal should not
        // leave servants in `accept`.
        stop.store(true, Ordering::SeqCst);
        for socket in [host.socket(), gate.socket()] {
            wake(socket).map_err(|e| format!("wake {}: {e}", socket.display()))?;
        }
        let model_turns = model_thread
            .join()
            .map_err(|_| "model thread panicked".to_string())?
            .map_err(|e| format!("model channel: {e}"))?;
        let (gate_requests, _answers) = gate_thread
            .join()
            .map_err(|_| "gate thread panicked".to_string())?
            .map_err(|e| format!("gate channel: {e}"))?;
        Ok::<_, String>((outcome, model_turns, gate_requests))
    })?;

    let receipt = runtime.block_on(receipt(&store, &attempt.task_id));

    match outcome {
        Ok(verdict) => {
            let (id, digest, ts, risk) = receipt?;
            runtime
                .block_on(stellwerk_task::receipt::write_anchor(
                    &store,
                    &attempt.task_id,
                ))
                .map_err(|e| format!("run.chain: {e}"))?;
            let measured = worker.last_outcome().ok_or_else(|| {
                format!(
                    "run produced no measured outcome: {}",
                    worker
                        .last_refusal()
                        .unwrap_or_else(|| "no refusal recorded".to_string())
                )
            })?;
            if measured.verdict != Verdict::Valid {
                return Err(format!(
                    "run outcome is not Valid: {:?} (stop={:?}, steps={}, turns={})",
                    measured.verdict, measured.stop_reason, measured.tool_steps, measured.turns
                ));
            }

            let command = format!("{} {}", resolved.program(), args.join(" "));
            let attest_id = format!("{}-attest", attempt.task_id);
            let claim_id = format!("{}-claim", attempt.task_id);
            let chain = vec![
                model_claim(&attempt.task_id, &claim_id, &digest, &ts),
                bound_attestation(
                    AttestationInput {
                        task_id: &attempt.task_id,
                        id: &attest_id,
                        command: &command,
                        result_hash: &digest,
                        ts: &ts,
                    },
                    &bindings,
                ),
            ];
            for entry in &chain {
                ledger
                    .append(entry)
                    .map_err(|e| format!("evidence append: {e}"))?;
            }
            let status = evidence_status(&chain).label();
            session.finish(RunState::Exited, Some(0), None);
            Ok(RunResult {
                run_id: session.run_id.to_string(),
                log_path: session.detached.then(|| paths.log.clone()),
                verdict: verdict_name(&verdict),
                receipt_id: id,
                store_path: db_path,
                ledger_path,
                gate: status.to_string(),
                risk,
                model_turns,
                gate_requests,
            })
        }
        Err(err) => {
            match receipt {
                Ok((id, _, _, _)) => eprintln!("receipt={} store={}", id, db_path.display()),
                Err(receipt_err) => eprintln!("receipt_error={receipt_err}"),
            }
            let detail = format!("run failed: {err}");
            session.finish(RunState::Failed, None, Some(&detail));
            Err(detail)
        }
    }
}

pub(crate) async fn receipt(
    store: &SqliteStore,
    task_id: &str,
) -> Result<(String, String, String, String), String> {
    let events = store
        .list_by_task(task_id)
        .await
        .map_err(|e| format!("read receipts for `{task_id}`: {e}"))?;
    let event = events
        .iter()
        .rev()
        .find(|event| event.event_type == "run.call")
        .ok_or_else(|| format!("no run.call receipt written for `{task_id}`"))?;
    let digest = event
        .payload
        .get("output_sha256")
        .cloned()
        .ok_or_else(|| format!("run.call receipt for `{task_id}` has no output_sha256"))?;
    let risk = event
        .payload
        .get("risk")
        .cloned()
        .unwrap_or_else(|| "Unclassified".to_string());
    Ok((event.id.clone(), digest, event.ts.clone(), risk))
}

pub(crate) fn verdict_name(verdict: &CallVerdict) -> String {
    match verdict {
        CallVerdict::Allow => "Allow".to_string(),
        CallVerdict::Ask => "Ask".to_string(),
        CallVerdict::Suspended => "Suspended".to_string(),
        CallVerdict::Deny { reason } => format!("Deny reason={reason}"),
    }
}

pub(crate) fn unique_temp_path(kind: &str, extension: &str) -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("clock before unix epoch: {e}"))?
        .as_nanos();
    let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stem = format!("stellwerk-n1-{kind}-{}-{nanos}-{seq}", std::process::id());
    let name = if extension.is_empty() {
        stem
    } else {
        format!("{stem}.{extension}")
    };
    Ok(std::env::temp_dir().join(name))
}

#[cfg(test)]
mod binding_tests {
    use super::git_root_from;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn nested_repo(depth: usize) -> (std::path::PathBuf, std::path::PathBuf) {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "stellwerk-git-root-{}-{nanos}-{depth}",
            std::process::id()
        ));
        std::fs::create_dir_all(root.join(".git")).expect("create .git");
        let mut leaf = root.clone();
        for level in 0..depth {
            leaf = leaf.join(format!("d{level}"));
        }
        std::fs::create_dir_all(&leaf).expect("create nested cwd");
        (root, leaf)
    }

    #[test]
    fn git_root_from_stops_after_sixteen_ancestors() {
        let (root, leaf) = nested_repo(15);
        assert_eq!(git_root_from(&leaf).expect("15 ancestors"), root);
        let _ = std::fs::remove_dir_all(&root);

        let (root, leaf) = nested_repo(16);
        assert!(
            git_root_from(&leaf).is_err(),
            "the 17th ancestor must not be searched"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
