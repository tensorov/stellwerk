//! Worker adapters: declared capabilities, explicit unsupported, and no silent fallback.
//!
//! The Pi adapter wraps the existing [`EngineAdapter`] surface (`probe` + `session`) rather
//! than inventing a second launch path. The fake adapter is offline and deterministic: it
//! never spawns a process. A capability an adapter does not offer is an explicit
//! `Unsupported`; an unselected adapter is an explicit `Unclassified`, never a default.

use std::process::Command;
use std::time::Duration;

use super::{EngineAdapter, EngineError, ProbeReport, SessionOutcome};

pub const CAPABILITY_PROBE: &str = "probe";
pub const CAPABILITY_SESSION: &str = "session";
pub const PI_ADAPTER: &str = "pi";
pub const FAKE_ADAPTER: &str = "offline-fake";

/// What an adapter can answer for. `Unsupported` names the offered set; `Unclassified`
/// means no adapter was selected, which is different from a selected adapter saying no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdapterState {
    Supported,
    Unsupported {
        adapter: &'static str,
        capability: String,
    },
    Unclassified,
}

pub trait WorkerAdapter {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> &'static [&'static str];

    fn capability(&self, capability: &str) -> AdapterState {
        if self.capabilities().contains(&capability) {
            AdapterState::Supported
        } else {
            AdapterState::Unsupported {
                adapter: self.name(),
                capability: capability.to_owned(),
            }
        }
    }

    fn probe(&self) -> Result<ProbeReport, EngineError>;
    fn session(&self, launch: Command, timeout: Duration) -> Result<SessionOutcome, EngineError>;
}

/// Existing Pi surface: `probe` and `session` only, delegated to the engine adapter.
pub struct PiAdapter<E> {
    engine: E,
}

impl<E> PiAdapter<E> {
    pub fn new(engine: E) -> Self {
        Self { engine }
    }
}

const PI_CAPABILITIES: &[&str] = &[CAPABILITY_PROBE, CAPABILITY_SESSION];

impl<E: EngineAdapter> WorkerAdapter for PiAdapter<E> {
    fn name(&self) -> &'static str {
        PI_ADAPTER
    }

    fn capabilities(&self) -> &'static [&'static str] {
        PI_CAPABILITIES
    }

    fn probe(&self) -> Result<ProbeReport, EngineError> {
        self.engine.probe()
    }

    fn session(&self, launch: Command, timeout: Duration) -> Result<SessionOutcome, EngineError> {
        self.engine.session(launch, timeout)
    }
}

/// Offline fake surface: deterministic answers without spawning any child process.
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeAdapter;

impl FakeAdapter {
    pub fn new() -> Self {
        Self
    }
}

const FAKE_CAPABILITIES: &[&str] = &[CAPABILITY_PROBE, CAPABILITY_SESSION];

impl WorkerAdapter for FakeAdapter {
    fn name(&self) -> &'static str {
        FAKE_ADAPTER
    }

    fn capabilities(&self) -> &'static [&'static str] {
        FAKE_CAPABILITIES
    }

    fn probe(&self) -> Result<ProbeReport, EngineError> {
        ProbeReport::available(FAKE_ADAPTER, "offline fake adapter; no process is launched")
    }

    fn session(&self, launch: Command, _timeout: Duration) -> Result<SessionOutcome, EngineError> {
        let program = launch.get_program().to_string_lossy();
        if program.is_empty() {
            return Err(EngineError::EmptyArgv);
        }
        let args: Vec<String> = launch
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        Ok(SessionOutcome {
            code: Some(0),
            stdout: format!("{FAKE_ADAPTER}: {program} {}\n", args.join(" ")),
            stderr: String::new(),
        })
    }
}

/// Selection is explicit: an unselected slot is `Unclassified`, not a hidden `None`.
pub enum AdapterSelection<'a> {
    Selected(&'a dyn WorkerAdapter),
    Unclassified,
}

impl AdapterSelection<'_> {
    pub fn capability(&self, capability: &str) -> AdapterState {
        match self {
            Self::Selected(adapter) => adapter.capability(capability),
            Self::Unclassified => AdapterState::Unclassified,
        }
    }
}
