#![forbid(unsafe_code)]
//! stellwerk-store: traits of storage and their SQLite implementation.
//!
//! Traits define **the only** way by which the rest of the federation is permitted
//! read and write the state. This makes future SQLite to Postgres switch
//! by changing the implementation, not the calls: see `docs/AX_INSPIRATION.md` §7.
//!
//! The data model is intentionally simple: `id TEXT PRIMARY KEY`, `data` — JSON,
//! `created_at`/`updated_at` — text. Columns for indexes are added later
//! by migrations, not by rewriting types.
//!
//! ## Implementation state
//!
//! Trays are ready. `SqliteStore` — **RED specification**: method bodies `todo!()`,
//! tests in `tests/` compile and fail. See internal log (not published), phase 4.

pub mod migrations;
pub mod sqlite;
pub mod traits;

pub use sqlite::SqliteStore;
pub use traits::{EventStore, ModuleRecord, ModuleStore, StoreError, TaskStore};
