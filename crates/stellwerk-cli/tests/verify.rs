use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use stellwerk_core::contract::{Event, EventRisk, EventSource};
use stellwerk_store::{EventStore, SqliteStore};

fn scratch_dir(name: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("sw-verify-{name}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn event(id: &str, event_type: &str, payload: &[(&str, &str)]) -> Event {
    let mut map = BTreeMap::new();
    for (key, value) in payload {
        map.insert((*key).to_owned(), (*value).to_owned());
    }
    Event {
        id: id.to_owned(),
        source: EventSource::System,
        event_type: event_type.to_owned(),
        actor: "module".to_owned(),
        workspace: Some("/tmp/work".to_owned()),
        risk: EventRisk::NotApplicable,
        payload: map,
        ts: "2026-12-09T00:00:00Z".to_owned(),
    }
}

fn call(id: &str) -> Event {
    event(
        id,
        "run.call",
        &[
            ("task_id", "task-1"),
            ("tool", "read"),
            ("module", "fs"),
            ("status", "succeeded"),
            ("interactive", "false"),
            ("output_sha256", "abc"),
        ],
    )
}

fn checkpoint(version: &str) -> Event {
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    let version = if version.is_empty() {
        manifest.version.to_string()
    } else {
        version.to_owned()
    };
    event(
        "task-1-policy-checkpoint",
        stellwerk_task::runner::POLICY_CHECKPOINT_EVENT,
        &[
            ("task_id", "task-1"),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &version),
            ("policy_digest", &manifest.digest),
        ],
    )
}

fn v2_call(id: &str, rule_id: &str) -> Event {
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    let version = manifest.version.to_string();
    event(
        id,
        "run.call",
        &[
            ("task_id", "task-1"),
            ("tool", "read"),
            ("module", "fs"),
            ("status", "succeeded"),
            ("interactive", "false"),
            ("output_sha256", "abc"),
            ("receipt_version", "stellwerk.receipt.v2"),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &version),
            ("policy_digest", &manifest.digest),
            ("rule_id", rule_id),
            ("reason_code", "read_only_local"),
        ],
    )
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(future)
}

fn run_verify(db: &Path, task: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .arg("verify")
        .arg("--store")
        .arg(db)
        .arg(task)
        .output()
        .expect("verify binary")
}

#[test]
fn verify_reports_verified_for_intact_chain() {
    let dir = scratch_dir("ok");
    let db = dir.join("receipts.db");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store
            .append(call("task-1-call-00000000"))
            .await
            .expect("append call");
        stellwerk_task::receipt::write_anchor(&store, "task-1")
            .await
            .expect("write anchor");
    });
    drop(store);

    let output = run_verify(&db, "task-1");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("verified"));
}

#[test]
fn verify_fails_when_receipt_added_after_anchor() {
    let dir = scratch_dir("mismatch");
    let db = dir.join("receipts.db");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store
            .append(call("task-1-call-00000000"))
            .await
            .expect("append first call");
        stellwerk_task::receipt::write_anchor(&store, "task-1")
            .await
            .expect("write anchor");
        store
            .append(call("task-1-call-00000001"))
            .await
            .expect("append second call");
    });
    drop(store);

    let output = run_verify(&db, "task-1");
    assert_eq!(output.status.code(), Some(5));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("failed"), "stdout={stdout}");
    assert!(stdout.contains("mismatch"), "stdout={stdout}");
}

#[test]
fn verify_fails_without_anchor() {
    let dir = scratch_dir("unanchored");
    let db = dir.join("receipts.db");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store
            .append(call("task-1-call-00000000"))
            .await
            .expect("append call");
    });
    drop(store);

    let output = run_verify(&db, "task-1");
    assert_eq!(output.status.code(), Some(5));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("failed"), "stdout={stdout}");
    assert!(stdout.contains("unanchored"), "stdout={stdout}");
}

#[test]
fn verify_fails_when_v2_rule_is_not_in_policy() {
    let dir = scratch_dir("rule-unknown");
    let db = dir.join("receipts.db");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store
            .append(checkpoint(""))
            .await
            .expect("append checkpoint");
        store
            .append(v2_call("task-1-call-00000000", "missing-rule"))
            .await
            .expect("append call");
        stellwerk_task::receipt::write_anchor(&store, "task-1")
            .await
            .expect("write anchor");
    });
    drop(store);

    let output = run_verify(&db, "task-1");
    assert_eq!(output.status.code(), Some(5));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("rule_unknown"), "stdout={stdout}");
}

#[test]
fn verify_fails_when_policy_checkpoint_version_is_tampered() {
    let dir = scratch_dir("policy-version");
    let db = dir.join("receipts.db");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store
            .append(checkpoint("999"))
            .await
            .expect("append checkpoint");
        store
            .append(v2_call("task-1-call-00000000", "r0-allow"))
            .await
            .expect("append call");
        stellwerk_task::receipt::write_anchor(&store, "task-1")
            .await
            .expect("write anchor");
    });
    drop(store);

    let output = run_verify(&db, "task-1");
    assert_eq!(output.status.code(), Some(5));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("policy_version_mismatch"),
        "stdout={stdout}"
    );
}

#[test]
fn verify_fails_for_empty_task() {
    let dir = scratch_dir("empty");
    let db = dir.join("receipts.db");
    let store = SqliteStore::open(&db).expect("open store");
    drop(store);

    let output = run_verify(&db, "task-1");
    assert_eq!(output.status.code(), Some(5));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("failed"), "stdout={stdout}");
    assert!(stdout.contains("empty"), "stdout={stdout}");
}

#[test]
fn key_gen_and_list_register_trusted_key() {
    use std::os::unix::fs::PermissionsExt;

    let home = scratch_dir("key-cli-home");
    let generated = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .arg("key")
        .arg("gen")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", &home)
        .output()
        .expect("key gen");
    let stdout = String::from_utf8_lossy(&generated.stdout);
    let stderr = String::from_utf8_lossy(&generated.stderr);
    assert_eq!(
        generated.status.code(),
        Some(0),
        "stdout={stdout}\nstderr={stderr}"
    );
    let kid = stdout
        .split_whitespace()
        .find_map(|part| part.strip_prefix("kid="))
        .expect("kid in output")
        .to_owned();
    assert_eq!(kid.len(), 16, "stdout={stdout}");
    let private = home.join(".config/stellwerk/receipt.key");
    let mode = std::fs::metadata(&private)
        .expect("private key metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "private key mode");
    assert!(home
        .join(format!(".local/share/stellwerk/keys/{kid}.pub"))
        .is_file());

    let listed = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .args(["key", "list"])
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", &home)
        .output()
        .expect("key list");
    let list_stdout = String::from_utf8_lossy(&listed.stdout);
    assert_eq!(listed.status.code(), Some(0), "stdout={list_stdout}");
    assert!(list_stdout.contains(&kid), "stdout={list_stdout}");
}
