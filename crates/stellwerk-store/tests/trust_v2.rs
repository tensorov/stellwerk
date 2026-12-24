//! RED specification: migration of trust v2 on a clean base.
//!
//! The clean base only knows `0001`–`0004`: tables `run`/`attestation` are missing.
//! Therefore, `0005_trust_v2` first creates the base trust tables (if they don't exist),
//! then adds policy fields. It checks the scheme and integrity of the old rows,
//! not the 'migration went smoothly' scenario.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;
use stellwerk_store::migrations::MIGRATIONS;
use stellwerk_store::SqliteStore;

/// Time-based file system: need to support repeated opening and `PRAGMA` through raw
/// connection, so `:memory:` it's not suitable.
struct TempDb(PathBuf);

impl TempDb {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock must be after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "stellwerk-trust-v2-{}-{tag}-{nanos}.db",
            std::process::id()
        ));
        TempDb(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

type Column = (String, i64, Option<String>);

fn table_info(conn: &Connection, table: &str) -> HashMap<String, Column> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("prepare table_info");
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        })
        .expect("query table_info");
    let mut out = HashMap::new();
    for row in rows {
        let (name, ty, notnull, dflt) = row.expect("table_info row");
        out.insert(name, (ty, notnull, dflt));
    }
    out
}

fn assert_column(
    cols: &HashMap<String, Column>,
    name: &str,
    ty: &str,
    notnull: i64,
    dflt: Option<&str>,
) {
    let (actual_ty, actual_notnull, actual_dflt) = cols
        .get(name)
        .unwrap_or_else(|| panic!("column {name} must exist"));
    assert_eq!(actual_ty, ty, "type of {name}");
    assert_eq!(*actual_notnull, notnull, "notnull of {name}");
    assert_eq!(
        actual_dflt.as_deref(),
        dflt,
        "default of {name} must stay unknown/NULL when absent"
    );
}

#[test]
fn empty_db_migrates_and_exposes_trust_v2_schema() {
    let db = TempDb::new("schema");
    {
        SqliteStore::open(db.path()).expect("empty db must migrate");
    }

    let conn = Connection::open(db.path()).expect("open migrated db");
    let run = table_info(&conn, "run");
    assert_column(&run, "trust_version", "INTEGER", 1, Some("1"));
    assert_column(&run, "policy_id", "TEXT", 0, None);
    assert_column(&run, "policy_version", "INTEGER", 0, None);
    assert_column(&run, "policy_digest", "TEXT", 0, None);
    assert_column(&run, "rule_id", "TEXT", 0, None);
    assert_column(&run, "reason_code", "TEXT", 0, None);

    let attestation = table_info(&conn, "attestation");
    assert_column(&attestation, "actor", "TEXT", 0, None);
    assert_column(&attestation, "evidence_version", "INTEGER", 1, Some("1"));

    let mut stmt = conn
        .prepare("PRAGMA index_list(run)")
        .expect("prepare index_list");
    let indexes: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .expect("query index_list")
        .map(|r| r.expect("index_list row"))
        .collect();
    assert!(
        indexes.iter().any(|name| name == "idx_run_policy_identity"),
        "index idx_run_policy_identity must exist, got {indexes:?}"
    );

    let mut stmt = conn
        .prepare("PRAGMA index_info(idx_run_policy_identity)")
        .expect("prepare index_info");
    let columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(2))
        .expect("query index_info")
        .map(|r| r.expect("index_info row"))
        .collect();
    assert_eq!(
        columns,
        vec!["policy_id", "policy_version", "policy_digest"]
    );
}

#[test]
fn legacy_rows_survive_with_null_policy_and_default_versions() {
    let db = TempDb::new("legacy");
    {
        let conn = Connection::open(db.path()).expect("open raw db");
        // Legacy form `run`/`attestation` Before v2: The base already has rows and labels.
        // `0001`–`0004`Therefore, the migrator will only perform `0005_trust_v2`.
        conn.execute_batch(
            "CREATE TABLE run (
                 id TEXT PRIMARY KEY, tenant_id TEXT NOT NULL, project_id TEXT,
                 status TEXT NOT NULL, data TEXT NOT NULL,
                 created_at TEXT NOT NULL, updated_at TEXT NOT NULL
             );
             CREATE TABLE attestation (
                 id TEXT PRIMARY KEY, run_id TEXT NOT NULL, tool TEXT NOT NULL,
                 args_hash TEXT NOT NULL, result_hash TEXT NOT NULL,
                 executor_id TEXT NOT NULL, sandbox_id TEXT NOT NULL,
                 ts TEXT NOT NULL, sig TEXT NOT NULL, data TEXT NOT NULL
             );
             CREATE TABLE schema_migrations (
                 version TEXT PRIMARY KEY, applied_at TEXT NOT NULL
             );
             INSERT INTO schema_migrations VALUES
                 ('0001_init', 't'), ('0002_indexes', 't'),
                 ('0003_payload', 't'), ('0004_data', 't');
             INSERT INTO run VALUES
                 ('run-1', 'tenant-1', NULL, 'running', '{}', 't', 't');
             INSERT INTO attestation VALUES
                 ('att-1', 'run-1', 'cargo', 'a', 'r', 'e', 's', 't', 'sg', '{}');",
        )
        .expect("legacy schema must install");
    }

    {
        SqliteStore::open(db.path()).expect("legacy db must migrate to v2");
    }

    let conn = Connection::open(db.path()).expect("reopen migrated db");
    let (trust_version, policy_id): (i64, Option<String>) = conn
        .query_row(
            "SELECT trust_version, policy_id FROM run WHERE id = 'run-1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("legacy run row must survive");
    assert_eq!(trust_version, 1, "trust_version must default to 1");
    assert_eq!(
        policy_id, None,
        "missing policy must stay NULL, not fabricated"
    );

    let (evidence_version, actor): (i64, Option<String>) = conn
        .query_row(
            "SELECT evidence_version, actor FROM attestation WHERE id = 'att-1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("legacy attestation row must survive");
    assert_eq!(evidence_version, 1, "evidence_version must default to 1");
    assert_eq!(actor, None, "legacy actor must stay NULL");
}

#[test]
fn opening_the_same_file_twice_is_idempotent() {
    let db = TempDb::new("idempotent");
    {
        SqliteStore::open(db.path()).expect("first open must migrate");
    }
    {
        SqliteStore::open(db.path()).expect("second open must not reapply or duplicate columns");
    }

    let conn = Connection::open(db.path()).expect("open migrated db");
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM schema_migrations WHERE version = '0005_trust_v2'",
            [],
            |row| row.get(0),
        )
        .expect("count migration");
    assert_eq!(count, 1, "0005_trust_v2 must be recorded exactly once");
}

#[test]
fn duplicate_version_registration_is_rejected() {
    let mut seen = HashSet::new();
    for (version, _) in MIGRATIONS {
        assert!(
            seen.insert(*version),
            "duplicate migration version in MIGRATIONS: {version}"
        );
    }

    let db = TempDb::new("duplicate");
    {
        SqliteStore::open(db.path()).expect("db must migrate");
    }
    let conn = Connection::open(db.path()).expect("open migrated db");
    let duplicate = conn.execute(
        "INSERT INTO schema_migrations (version, applied_at)
         VALUES ('0005_trust_v2', 't')",
        [],
    );
    assert!(
        duplicate.is_err(),
        "schema_migrations PK must reject a duplicate version registration"
    );
}
