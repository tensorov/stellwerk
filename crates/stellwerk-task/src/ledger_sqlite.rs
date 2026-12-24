//! # SQLite-implementation `EvidenceLedger`
//!
//! Separate table `evidence_ledger`, not `tasks/events/modules` from
//! `stellwerk-store`. Separation is mandatory: the chain of evidence makes
//! "verified record" verifiable, and the storage's refusal has no right to drop it
//! event-log. Schema is described here, `sqlite.rs` neighboring crate is not touched.
//!
//! Order of records — by monotonic sequence of insertion (`seq`), and not by
//! `ts` (two records may divide time) and not by `id` (order of insertion is not required
//! to coincide with lexicographical). `chain_tail` Order does not depend on
//! permutation of evidence protects exactly `entries`.
//!
//! `append` storage refusal **Returns** through `LedgerError::Unavailable`, not
//! loses: a record no one knows about, and a record that was rejected, otherwise
//! look the same (Law 6).

use std::path::Path;
use std::sync::Mutex;

use rusqlite::Connection;

use crate::evidence::{EvidenceEntry, EvidenceLedger, LedgerError};

/// Schema of a separate evidence table. `seq` — `AUTOINCREMENT`and then
/// remote record prevented reuse of its number and new fact did not stand
/// on old. `id` unique: two records with the same id — not two records, and
/// repetition is rejected by the storage, not silently duplicated.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS evidence_ledger (
    seq     INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id TEXT NOT NULL,
    id      TEXT NOT NULL UNIQUE,
    data    TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS evidence_ledger_task_seq
    ON evidence_ledger (task_id, seq);
";

/// Chain of evidence on SQLite. `Mutex<Connection>` — as and in
/// `stellwerk-store`: connection rusqlite not `Sync`, but one lock on all
/// connection — a conscious concession to simplicity, federation writes little.
pub struct SqliteEvidenceLedger {
    conn: Mutex<Connection>,
}

impl SqliteEvidenceLedger {
    /// Opens the database and creates a table if it does not exist. `path` can be
    /// `:memory:`: for tests and dry-run.
    pub fn open(path: &Path) -> Result<Self, LedgerError> {
        let conn = Connection::open(path).map_err(unavailable)?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self, LedgerError> {
        conn.execute_batch(SCHEMA).map_err(unavailable)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Records of tasks in insertion order. Separate fallible-method: trait
    /// `entries` does not return `Result`, so the read is still possible here
    /// express, but in the trait - there is none.
    fn read(&self, task_id: &str) -> Result<Vec<EvidenceEntry>, LedgerError> {
        let conn = self.conn.lock().map_err(|_| LedgerError::Poisoned)?;
        let mut stmt = conn
            .prepare("SELECT data FROM evidence_ledger WHERE task_id = ?1 ORDER BY seq")
            .map_err(unavailable)?;
        let rows = stmt
            .query_map([task_id], |row| row.get::<_, String>(0))
            .map_err(unavailable)?;
        let mut entries = Vec::new();
        for row in rows {
            let data = row.map_err(unavailable)?;
            entries.push(serde_json::from_str(&data).map_err(unavailable)?);
        }
        Ok(entries)
    }
}

/// Convert any storage error into `LedgerError::Unavailable` with reason
/// literally. There is no special wrapping around the message: a fabricated text
/// would give a fabricated response to the investigation.
fn unavailable(error: impl std::fmt::Display) -> LedgerError {
    LedgerError::Unavailable {
        reason: error.to_string(),
    }
}

impl EvidenceLedger for SqliteEvidenceLedger {
    fn append(&mut self, entry: &EvidenceEntry) -> Result<(), LedgerError> {
        let data = serde_json::to_string(entry).map_err(unavailable)?;
        let conn = self.conn.lock().map_err(|_| LedgerError::Poisoned)?;
        conn.execute(
            "INSERT INTO evidence_ledger (task_id, id, data) VALUES (?1, ?2, ?3)",
            rusqlite::params![&entry.task_id, &entry.id, data],
        )
        .map(|_| ())
        .map_err(unavailable)
    }

    fn entries(&self, task_id: &str) -> Vec<EvidenceEntry> {
        match self.read(task_id) {
            Ok(entries) => entries,
            // Trait returns `Vec`, not `Result`: return an empty list when
            // Refusing to read would emit «no evidence» for the absence of
            // records. Silence here is indistinguishable from a conscious response, so
            // Refusing to read stops the caller loudly (Law 6).
            Err(error) => panic!("evidence ledger read failed: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::model_claim;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    /// Sends a mutex lock in the form of real panic to the flow holding the lock.
    fn poisoned_ledger() -> SqliteEvidenceLedger {
        let ledger = SqliteEvidenceLedger::open(Path::new(":memory:"))
            .expect("open in-memory ledger for test");
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Ok(_guard) = ledger.conn.lock() {
                panic!("poison");
            }
        }));
        assert!(
            ledger.conn.is_poisoned(),
            "mutex must be poisoned by the panic"
        );
        ledger
    }

    #[test]
    fn read_returns_poisoned_when_mutex_is_poisoned() {
        // Given: chain with poisoned mutex
        let ledger = poisoned_ledger();
        // When: reading task records
        let result = ledger.read("t");
        // Then: typed error, not panic
        assert_eq!(result, Err(LedgerError::Poisoned));
    }

    #[test]
    fn append_returns_poisoned_when_mutex_is_poisoned() {
        // Given: chain with poisoned mutex and record
        let mut ledger = poisoned_ledger();
        let entry = model_claim("t", "id", "hash", "ts");
        // When: adding record
        let result = ledger.append(&entry);
        // Then: typed error, not panic
        assert_eq!(result, Err(LedgerError::Poisoned));
    }
}
