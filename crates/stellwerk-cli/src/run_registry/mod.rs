//! Persistent run registry for `stellwerk run`.
//!
//! The registry is deliberately separate from the task store: a run records
//! process identity (pid, pgid, start ticks) and ephemeral paths, while task
//! status remains owned by `stellwerk-task`. `cancel` therefore changes a run
//! to `Cancelled` without pretending a task was cancelled.

mod cancel;
mod error;
mod identity;
mod lifecycle;
mod record;
mod store;
mod types;

pub use self::error::RegistryError;
pub use self::identity::{default_registry_dir, ProcessIdentity};
pub use self::record::RunRecord;
pub use self::store::RunRegistry;
pub use self::types::{CancelOutcome, CleanupState, RunId, RunPaths, RunState};
