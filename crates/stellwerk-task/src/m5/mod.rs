//! # Unified interface for agent session launch
//!
//! Engine - the only place where stellwerk communicates with the external agent program.
//! The sandbox and trust boundaries are checked now `bwrap`, not by the presence of Pi, therefore
//! the contract and fixture are constructed so that boundary checking does not require Pi.
//!
//! Budgets, sandboxes, and approval are not included here: otherwise, the availability check would have been performed.
//! Policy, which does not yet exist, and the fixture would have started creating it.

// The sandbox lives as a separate submodule: it collects and rejects, but does not launch.
pub mod sandbox_bwrap;
// P4.5: Landlock helper, because bwrap has no Landlock switch.
pub mod sandbox_landlock;
// Session identity: catalog, explicit set of tools, limit, identifier.
pub mod session_identity;
// Secrets: agent environment, command arguments, and proxy — three places where the token does not appear.
pub mod secrets;
// Integrator profile: the list of visible paths is defined in code, and there are no paths to foreign secrets.
pub mod integrator_profile;
// Model transport: frames on host socket, route selects host, not sandbox.
pub mod model_transport;
// Conduct: parsing base address, TLS, and reading response — bytes without policy.
pub mod http_wire;
// Gate channel: verdict by tool DO effect, risk classifies host.
pub mod gate_channel;
// Backend: frame of movement goes to OpenAI-compatible service, network is only available to host.
pub mod model_backend;
pub mod worker_adapter;
// Leak canaries and exit beyond boundaries: Clean, Suspicious{rule_id} or Unclassified.
pub mod canary;
// Ephemeral canary files with memory-only nonce material.
pub mod ephemeral_canary;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use thiserror::Error;

/// Availability report of engine. Reason — field, not ornament: "unavailable" without reason
/// Incident analysis is useless. Fields are closed — the report is collected only through
/// constructors, and both require a non-empty reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeReport {
    engine: String,
    available: bool,
    reason: String,
}

impl ProbeReport {
    /// Available — and here's why: 'works without explanation' silences the very case itself.
    pub fn available(engine: &str, reason: &str) -> Result<Self, EngineError> {
        Self::build(engine, true, reason)
    }

    /// Unavailable — and here's why: 'no file' and 'no execution permission' are different
    /// incidents, but silently `false` merges them into one.
    pub fn unavailable(engine: &str, reason: &str) -> Result<Self, EngineError> {
        Self::build(engine, false, reason)
    }

    /// General door: empty reason — absence of data, not a verdict, therefore `Err`.
    fn build(engine: &str, available: bool, reason: &str) -> Result<Self, EngineError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(EngineError::NoReason {
                engine: engine.to_owned(),
            });
        }
        Ok(Self {
            engine: engine.to_owned(),
            available,
            reason: reason.to_owned(),
        })
    }

    /// Engine name on report: it is by this name that it is searched in logs, not by the path to the program.
    pub fn engine(&self) -> &str {
        &self.engine
    }

    /// Verdict `probe()`.
    pub fn is_available(&self) -> bool {
        self.available
    }

    /// Why the verdict is this; a non-empty line is guaranteed by construction.
    pub fn reason(&self) -> &str {
        &self.reason
    }
}

/// Engine refusal. "No data" and "refusal" must be different options, otherwise
/// Absence of reason is read as a solution (Law 6).
#[derive(Debug, Error)]
pub enum EngineError {
    /// The reason was not given: an empty line is a lack of data, not a verdict.
    #[error("probe report for `{engine}` was built without a reason")]
    NoReason { engine: String },
    /// Launch nothing: prepared launch did not name the program. Not «session no
    /// "success": her was not there.
    #[error("launch names no program: there is nothing to run")]
    EmptyArgv,
    /// The process did not start — the engine was not present. This is not an engine refusal.
    #[error("`{program}` did not start: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
    /// The budget is exhausted and the process is terminated: 'did not happen' and 'did not start' are handled differently.
    #[error("`{program}` exceeded its budget {timeout:?}")]
    TimedOut { program: String, timeout: Duration },
    /// Status or output is lost: the session was running, but its words were not read.
    #[error("session output lost: {source}")]
    Io { source: std::io::Error },
}

/// Unified session launch interface: say whether the engine is available, and conduct one session.
/// Budgets beyond `timeout`, sandbox and approval — responsibility of the initiator (see module header).
pub trait EngineAdapter {
    /// Availability along with the reason, and nothing is launched: the list of engines is collected, not lifting them all, otherwise it is impossible to show the report or know that Pi is not installed.
    /// One session: executes the PREPARED run — the command, built by the caller
    fn probe(&self) -> Result<ProbeReport, EngineError>;

    /// One session: executes the PREPARED run — the command, built by the caller
    /// (`Sandbox::command` + explicit variable set), not built here from `argv`.
    /// Adapter does not build the command itself: otherwise bwrap and `env_clear` remain decoration,
    /// not guarantee (ADR-0016). Budget exhaustion - separate denial.
    fn session(&self, launch: Command, timeout: Duration) -> Result<SessionOutcome, EngineError>;
}

/// Session result. Non-zero code - data, not denial: agent said and left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOutcome {
    /// Exit code; `None` — process killed by signal, no code exists.
    pub code: Option<i32>,
    /// stdout and stderr separately: merging loses the culprit.
    pub stdout: String,
    pub stderr: String,
}

/// Fixture must call itself a fixture: the engine behaving as real, but
/// accounting for real, gives a false green result.
pub const FIXTURE_ENGINE: &str = "fixture-engine";

/// Fixture engine: contract entirely, including timeout and unavailability, because
/// checking trust boundaries should not depend on the presence of real Pi.
#[derive(Debug, Clone)]
pub struct FixtureEngine {
    program: PathBuf,
}

impl FixtureEngine {
    /// Constructor NOTHING does not launch, write, or change the environment: compiling the list
    /// engines, you cannot require creating a file or raising a process - otherwise
    /// it would be 'launch everyone to find out who is alive'.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }
}

impl EngineAdapter for FixtureEngine {
    fn probe(&self) -> Result<ProbeReport, EngineError> {
        let program = self.program.display();
        match executable(&self.program) {
            Ok(()) => {
                let why = format!("{FIXTURE_ENGINE}: `{program}` is an executable file");
                ProbeReport::available(FIXTURE_ENGINE, &why)
            }
            Err(why) => {
                let why = format!("{FIXTURE_ENGINE}: `{program}` is unusable: {why}");
                ProbeReport::unavailable(FIXTURE_ENGINE, &why)
            }
        }
    }

    fn session(
        &self,
        mut launch: Command,
        timeout: Duration,
    ) -> Result<SessionOutcome, EngineError> {
        // Launching without a program - 'launching nothing', not 'session failed': different incidents
        // Program is called prepared launch, not adapter.
        let program = launch.get_program().to_string_lossy().into_owned();
        if program.is_empty() {
            return Err(EngineError::EmptyArgv);
        }
        let mut child = launch
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| EngineError::Spawn {
                program: program.clone(),
                source,
            })?;
        // Budget is kept by survey `try_wait`, not `wait`: `wait` would be stuck forever.
        let deadline = Instant::now() + timeout;
        while !finished(&mut child)? && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        if !finished(&mut child)? {
            // We kill: otherwise, 'budget is exhausted' would mean 'we stopped looking'.
            let _ = child.kill();
            return Err(EngineError::TimedOut {
                program: program.clone(),
                timeout,
            });
        }
        let Output {
            status,
            stdout,
            stderr,
        } = child
            .wait_with_output()
            .map_err(|source| EngineError::Io { source })?;
        Ok(SessionOutcome {
            code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

/// Is the process still alive. 'I don't know' and 'dead' are not one: the reading error is going by refusal,
/// not silently `false`,
fn finished(child: &mut Child) -> Result<bool, EngineError> {
    Ok(child
        .try_wait()
        .map_err(|source| EngineError::Io { source })?
        .is_some())
}

/// which would be read as 'no process'. `probe()` not entitled to raise
/// process. Right to execution is part of availability: an unexecutable file cannot be started,
/// and the directory cannot be executed at all.
fn executable(program: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(program).map_err(|why| format!("metadata: {why}"))?;
    if !meta.is_file() {
        return Err(format!("not a file: `{}`", program.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(format!("not executable: `{}`", program.display()));
        }
    }
    Ok(())
}
