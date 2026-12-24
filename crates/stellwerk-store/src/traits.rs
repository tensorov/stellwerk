//! Trait storage. This is the only allowed point of access to the state.
//!
//! Requirements for traits, fixed by the contract:
//!
//! * **async** — call may cross the DB/network boundary, so blocking is not allowed
//!   runtime. Each signature returns `impl Future + Send`: `Send` required,
//!   otherwise the store cannot be held in the task that moves between flows.
//! * **Send + Sync** — traits are implemented with shared structures: several
//!   workers write events in parallel (see `tests/concurrent.rs`).
//! * **errors through `StoreError`** — not through `String` and not through `anyhow`:
//!   the code that causes the error must distinguish between 'no such task' and 'database is unavailable'.

use std::future::Future;

use serde::{Deserialize, Serialize};
use stellwerk_core::contract::{Event, ModuleKind, RiskClass, Source, TaskSpec, TaskStatus};

/// Storage error. It distinguishes semantic cases because they require
/// different reactions: `NotFound` — this is the path, `Conflict` — this is a scheduling error.
/// `Sqlite` — this is infrastructure.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// The requested record does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// The record already exists with different content.
    #[error("conflict: {0}")]
    Conflict(String),
    /// The data failed serialization or deserialization.
    #[error("serialization: {0}")]
    Serialization(#[from] serde_json::Error),
    /// Database driver error. Text, not source: the driver cannot be cloned.
    #[error("sqlite: {0}")]
    Sqlite(String),
    /// Migration did not apply.
    #[error("migration: {0}")]
    Migration(String),
    /// The operation has not been implemented yet — RED specification.
    #[error("not implemented: {0}")]
    NotImplemented(&'static str),
}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sqlite(e.to_string())
    }
}

/// Record of module registry in the form it keeps in federation.
///
/// This is a projection `stellwerk_registry::model::Module`, not its copy: crate store
/// does not depend on registry (otherwise a cycle would have been created), so it repeats only
/// Fields required for storage and selection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModuleRecord {
    /// Module name — primary key in the registry.
    pub name: String,
    /// Module type.
    pub kind: ModuleKind,
    /// Risk class, if assigned.
    pub risk: Option<RiskClass>,
    /// Module source.
    pub source: Source,
    /// Command for launching MCP modules.
    pub command: Option<String>,
    /// Tools that the module adds.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Measured price of the module in context tokens.
    pub context_cost_tokens: u64,
}

/// Task storage.
pub trait TaskStore: Send + Sync {
    /// Creates a task. Returns the saved specification.
    fn create(&self, spec: TaskSpec) -> impl Future<Output = Result<TaskSpec, StoreError>> + Send;

    /// Reads a task by identifier.
    fn get(&self, id: &str) -> impl Future<Output = Result<Option<TaskSpec>, StoreError>> + Send;

    /// Changes the status of a task. Absence of a task — `NotFound`.
    fn update_status(
        &self,
        id: &str,
        status: TaskStatus,
    ) -> impl Future<Output = Result<TaskSpec, StoreError>> + Send;

    /// Reads the actual status of one task — without checking 12 options.
    ///
    /// Absence of a task — `Ok(None)`. Unreadable status value in the database —
    /// error, not `None` and NOT `Draft`: unknown should not look like
    /// default value.
    fn status_of(
        &self,
        id: &str,
    ) -> impl Future<Output = Result<Option<TaskStatus>, StoreError>> + Send;

    /// Writes status CONDITIONAL: only if the task is currently in `expected`.
    ///
    /// `true` — exactly one task has been updated; `false` — expected state is not
    /// matched or the task does not exist. Separate calls do not form one transaction,
    /// therefore the check must live within the `UPDATE`, and the caller is responsible
    /// View the line counter: zero updated lines is not an error in SQLite.
    fn compare_and_set_status(
        &self,
        id: &str,
        expected: TaskStatus,
        next: TaskStatus,
    ) -> impl Future<Output = Result<bool, StoreError>> + Send;

    /// All tasks in status.
    fn list_by_status(
        &self,
        status: TaskStatus,
    ) -> impl Future<Output = Result<Vec<TaskSpec>, StoreError>> + Send;

    /// All tasks of the workspace.
    fn list_by_workspace(
        &self,
        workspace_id: &str,
    ) -> impl Future<Output = Result<Vec<TaskSpec>, StoreError>> + Send;
}

/// Event store: append-only stream.
pub trait EventStore: Send + Sync {
    /// Appends an event to the end of the stream.
    fn append(&self, event: Event) -> impl Future<Output = Result<(), StoreError>> + Send;

    /// Events since `ts` inclusive, by increasing time.
    fn list_since(&self, ts: &str) -> impl Future<Output = Result<Vec<Event>, StoreError>> + Send;

    /// Events of a specific task.
    fn list_by_task(
        &self,
        task_id: &str,
    ) -> impl Future<Output = Result<Vec<Event>, StoreError>> + Send;
}

/// Repository of module registry.
pub trait ModuleStore: Send + Sync {
    /// Reads a module by name.
    fn get(
        &self,
        name: &str,
    ) -> impl Future<Output = Result<Option<ModuleRecord>, StoreError>> + Send;

    /// All modules, by name.
    fn list(&self) -> impl Future<Output = Result<Vec<ModuleRecord>, StoreError>> + Send;

    /// Creates or replaces a module record (upsert). Idempotent by name.
    fn upsert_lock_entry(
        &self,
        record: ModuleRecord,
    ) -> impl Future<Output = Result<(), StoreError>> + Send;
}
