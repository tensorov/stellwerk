use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::RegistryError;

static RUN_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RunId(String);

impl RunId {
    pub fn generate() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
        Self(format!("r-{}-{nanos}-{seq}", std::process::id()))
    }

    pub fn parse(value: &str) -> Result<Self, RegistryError> {
        let valid = !value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if valid {
            Ok(Self(value.to_owned()))
        } else {
            Err(RegistryError::Invalid(format!(
                "run id `{value}` is not a safe identifier"
            )))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Starting,
    Running,
    Cancelling,
    Cancelled,
    Exited,
    Failed,
    Lost,
}

impl RunState {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Starting => "Starting",
            Self::Running => "Running",
            Self::Cancelling => "Cancelling",
            Self::Cancelled => "Cancelled",
            Self::Exited => "Exited",
            Self::Failed => "Failed",
            Self::Lost => "Lost",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self, RegistryError> {
        match value {
            "Starting" => Ok(Self::Starting),
            "Running" => Ok(Self::Running),
            "Cancelling" => Ok(Self::Cancelling),
            "Cancelled" => Ok(Self::Cancelled),
            "Exited" => Ok(Self::Exited),
            "Failed" => Ok(Self::Failed),
            "Lost" => Ok(Self::Lost),
            other => Err(RegistryError::Invalid(format!(
                "unknown run state `{other}`"
            ))),
        }
    }

    pub(super) fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Cancelled | Self::Exited | Self::Failed | Self::Lost
        )
    }
}

impl fmt::Display for RunState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupState {
    Pending,
    Done,
    Partial,
}

impl CleanupState {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Done => "Done",
            Self::Partial => "Partial",
        }
    }

    pub(super) fn parse(value: &str) -> Result<Self, RegistryError> {
        match value {
            "Pending" => Ok(Self::Pending),
            "Done" => Ok(Self::Done),
            "Partial" => Ok(Self::Partial),
            other => Err(RegistryError::Invalid(format!(
                "unknown cleanup state `{other}`"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPaths {
    pub run_root: PathBuf,
    pub workspace: PathBuf,
    pub tmp: PathBuf,
    pub socket_dir: PathBuf,
    pub receipt_store: PathBuf,
    pub ledger: PathBuf,
    pub log: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelOutcome {
    Cancelled,
    AlreadyTerminal(RunState),
    Lost(String),
}
