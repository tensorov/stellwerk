//! E-01: the fleet schema is one migration head and its tables/indexes exist.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use stellwerk_store::migrations::MIGRATIONS;
use stellwerk_store::SqliteStore;

struct TempDb(PathBuf);

impl TempDb {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "stellwerk-fleet-schema-{}-{tag}-{nanos}.db",
            std::process::id()
        ));
        Self(path)
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[test]
fn empty_db_migrates_fleet_tables_indexes_and_one_0006_head() {
    let db = TempDb::new("empty");
    {
        SqliteStore::open(&db.0).expect("empty db must apply migrations");
    }
    {
        SqliteStore::open(&db.0).expect("second open must be idempotent");
    }
    let conn = Connection::open(&db.0).expect("open migrated db");

    for table in [
        "fleet_member",
        "fleet_trigger",
        "fleet_queue",
        "ledger_partition",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |row| row.get(0),
            )
            .expect("query sqlite_master");
        assert_eq!(exists, 1, "missing fleet table {table}");
    }
    for index in [
        "idx_fleet_member_identity",
        "idx_fleet_trigger_priority",
        "idx_fleet_queue_state",
        "idx_ledger_partition_tenant",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                [index],
                |row| row.get(0),
            )
            .expect("query sqlite_master");
        assert_eq!(exists, 1, "missing fleet index {index}");
    }

    let applied: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version='0006_fleet'",
            [],
            |row| row.get(0),
        )
        .expect("count migration row");
    assert_eq!(applied, 1, "0006_fleet must be recorded once");

    let heads: Vec<&str> = MIGRATIONS
        .iter()
        .map(|(version, _)| *version)
        .filter(|version| version.starts_with("0006"))
        .collect();
    assert_eq!(heads, vec!["0006_fleet"], "exactly one 0006 migration head");
    let positions: Vec<usize> = MIGRATIONS
        .iter()
        .enumerate()
        .filter(|(_, (version, _))| version.starts_with("0006"))
        .map(|(index, _)| index)
        .collect();
    assert_eq!(
        positions,
        vec![MIGRATIONS.len() - 1],
        "0006 is the last head"
    );
}

#[test]
fn fleet_tables_enforce_explicit_states_and_unique_members() {
    let db = TempDb::new("constraints");
    let _ = SqliteStore::open(&db.0).expect("open migrated db");
    let conn = Connection::open(&db.0).expect("open raw db");

    conn.execute(
        "INSERT INTO fleet_queue
         (id, task_id, payload, state, created_at, updated_at)
         VALUES ('q1', 't1', '{}', 'queued', 'now', 'now')",
        [],
    )
    .expect("queued job inserts");
    assert!(
        conn.execute(
            "INSERT INTO fleet_queue
             (id, task_id, payload, state, created_at, updated_at)
             VALUES ('q2', 't2', '{}', 'mystery', 'now', 'now')",
            [],
        )
        .is_err(),
        "unknown queue state must be rejected, not defaulted"
    );
    for (id, identity) in [("m1", "worker-a"), ("m2", "worker-a")] {
        let result = conn.execute(
            "INSERT INTO fleet_member
             (id, identity, capabilities, public_key, signature, expires_at_unix, enrolled_at_unix)
             VALUES (?1, ?2, '[]', '00', 'sig', 10, 1)",
            [id, identity],
        );
        if id == "m1" {
            result.expect("first identity inserts");
        } else {
            assert!(result.is_err(), "duplicate identity must not enroll");
        }
    }
}
