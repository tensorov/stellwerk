use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use stellwerk_core::contract::{Event, EventRisk, EventSource};
use stellwerk_store::{EventStore, SqliteStore};

fn scratch_dir(name: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("sw-export-{name}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn repo_root() -> PathBuf {
    let mut dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    loop {
        if dir.join(".git").exists() {
            return dir;
        }
        assert!(
            dir.pop(),
            "no .git found above {}",
            env!("CARGO_MANIFEST_DIR")
        );
    }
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

fn checkpoint() -> Event {
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    event(
        "task-1-policy-checkpoint",
        stellwerk_task::runner::POLICY_CHECKPOINT_EVENT,
        &[
            ("task_id", "task-1"),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &manifest.version.to_string()),
            ("policy_digest", &manifest.digest),
        ],
    )
}

fn call() -> Event {
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    event(
        "task-1-call-00000000",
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
            ("policy_version", &manifest.version.to_string()),
            ("policy_digest", &manifest.digest),
            ("rule_id", "r0-allow"),
            ("reason_code", "read_only_local"),
        ],
    )
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(future)
}

fn run_export(db: &Path, out: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .arg("export")
        .arg("--store")
        .arg(db)
        .arg("--task")
        .arg("task-1")
        .arg("--out")
        .arg(out)
        .output()
        .expect("export binary")
}

fn run_verify_bundle(bundle: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .arg("verify")
        .arg("--bundle")
        .arg(bundle)
        .output()
        .expect("verify binary")
}

fn read_bundle(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(path).expect("read bundle")).expect("parse bundle")
}

fn write_bundle(path: &Path, bundle: &serde_json::Value) {
    std::fs::write(path, serde_json::to_vec_pretty(bundle).expect("serialize")).expect("write");
}

fn stdout_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn verified_store(name: &str) -> (PathBuf, PathBuf) {
    let dir = scratch_dir(name);
    let db = dir.join("receipts.db");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store.append(checkpoint()).await.expect("append checkpoint");
        store.append(call()).await.expect("append call");
        stellwerk_task::receipt::write_anchor(&store, "task-1")
            .await
            .expect("write anchor");
    });
    drop(store);
    let out = dir.join("bundle.json");
    (db, out)
}

#[test]
fn export_writes_a_bundle_that_verifies_offline() {
    let (db, out) = verified_store("roundtrip");
    let export = run_export(&db, &out);
    assert_eq!(
        export.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&export.stderr)
    );
    let stdout = String::from_utf8_lossy(&export.stdout);
    assert!(stdout.contains("exported"), "stdout={stdout}");
    assert!(out.is_file(), "bundle must exist");

    let bundle: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&out).expect("read bundle")).expect("parse bundle");
    assert_eq!(bundle["version"], "stellwerk.receipt-bundle.v1");
    assert_eq!(bundle["task_id"], "task-1");
    assert!(bundle["events"].as_array().expect("events").len() >= 3);

    let verify = run_verify_bundle(&out);
    assert_eq!(
        verify.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let stdout = String::from_utf8_lossy(&verify.stdout);
    assert!(stdout.contains("verified"), "stdout={stdout}");
}

#[test]
fn verify_bundle_rejects_a_tampered_policy_checkpoint() {
    let (db, out) = verified_store("tampered");
    assert_eq!(run_export(&db, &out).status.code(), Some(0));

    let mut bundle: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&out).expect("read bundle")).expect("parse bundle");
    let checkpoint = bundle["events"]
        .as_array_mut()
        .expect("events")
        .iter_mut()
        .find(|event| event["event_type"] == "policy.checkpoint")
        .expect("policy checkpoint");
    checkpoint["payload"]["policy_version"] = serde_json::json!("999");
    std::fs::write(&out, serde_json::to_vec_pretty(&bundle).expect("serialize")).expect("write");

    let verify = run_verify_bundle(&out);
    assert_eq!(verify.status.code(), Some(5));
    let stdout = String::from_utf8_lossy(&verify.stdout);
    assert!(
        stdout.contains("policy_version_mismatch"),
        "stdout={stdout}"
    );
}

#[test]
fn export_writes_manifest_policy_snapshot_and_readme() {
    let (db, out) = verified_store("manifest");
    assert_eq!(run_export(&db, &out).status.code(), Some(0));

    let bundle = read_bundle(&out);
    assert_eq!(
        bundle["manifest"]["version"],
        "stellwerk.receipt-bundle.manifest.v1"
    );
    assert_eq!(bundle["manifest"]["task_id"], "task-1");
    assert_eq!(bundle["manifest"]["receipt_count"], 1);
    assert_eq!(
        bundle["manifest"]["event_count"],
        bundle["events"].as_array().expect("events").len()
    );
    assert!(bundle["manifest"]["chain_tail"]
        .as_str()
        .is_some_and(|tail| !tail.is_empty()));
    assert_eq!(
        bundle["manifest"]["content_sha256"]
            .as_str()
            .expect("content hash")
            .len(),
        64
    );

    let command = out.display().to_string();
    let verify_command = bundle["manifest"]["verify_command"]
        .as_str()
        .expect("verify command");
    assert!(
        verify_command.contains("stellwerk verify --bundle"),
        "verify_command={verify_command}"
    );
    assert!(
        verify_command.contains(&command),
        "verify_command={verify_command}"
    );
    assert!(bundle["policy"]["source"]
        .as_str()
        .expect("policy source")
        .contains("[policy]"));
    assert_eq!(bundle["snapshots"][0], "task-1-chain");

    let readme = bundle["readme"].as_str().expect("readme");
    assert!(
        readme.contains("stellwerk verify --bundle"),
        "readme={readme}"
    );
    assert!(readme.contains(&command), "readme={readme}");
}

#[test]
fn verify_bundle_succeeds_after_the_store_is_deleted() {
    let (db, out) = verified_store("deleted-store");
    assert_eq!(run_export(&db, &out).status.code(), Some(0));
    std::fs::remove_file(&db).expect("delete store");

    let verify = run_verify_bundle(&out);
    assert_eq!(
        verify.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(stdout_of(&verify).contains("verified"));
}

#[test]
fn export_then_verify_succeeds_from_a_clean_checkout() {
    let (db, out) = verified_store("clean-checkout");
    assert_eq!(run_export(&db, &out).status.code(), Some(0));
    std::fs::remove_file(&db).expect("delete store");

    let clean = scratch_dir("clean-checkout-repo");
    let clone = Command::new("git")
        .args(["clone", "--no-local", "--quiet"])
        .arg(repo_root())
        .arg(&clean)
        .status()
        .expect("git clone");
    assert!(clone.success(), "git clone failed");
    let status = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&clean)
        .output()
        .expect("git status");
    assert!(status.status.success(), "git status failed");
    assert!(
        status.stdout.is_empty(),
        "clean checkout is dirty: {}",
        String::from_utf8_lossy(&status.stdout)
    );

    let verify = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .arg("verify")
        .arg("--bundle")
        .arg(&out)
        .current_dir(&clean)
        .output()
        .expect("verify binary");
    assert_eq!(
        verify.status.code(),
        Some(0),
        "stderr={}",
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(stdout_of(&verify).contains("verified"));
}

#[test]
fn verify_bundle_rejects_a_tampered_event_byte() {
    let (db, out) = verified_store("event-tamper");
    assert_eq!(run_export(&db, &out).status.code(), Some(0));

    let mut bundle = read_bundle(&out);
    let call = bundle["events"]
        .as_array_mut()
        .expect("events")
        .iter_mut()
        .find(|event| event["event_type"] == "run.call")
        .expect("call event");
    call["payload"]["output_sha256"] = serde_json::json!("abd");
    write_bundle(&out, &bundle);

    let verify = run_verify_bundle(&out);
    assert_eq!(
        verify.status.code(),
        Some(5),
        "stderr={}",
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(!stdout_of(&verify).contains("verified"));
}

#[test]
fn verify_bundle_requires_a_bundled_policy() {
    let (db, out) = verified_store("no-policy");
    assert_eq!(run_export(&db, &out).status.code(), Some(0));

    let mut bundle = read_bundle(&out);
    bundle.as_object_mut().expect("object").remove("policy");
    write_bundle(&out, &bundle);

    let verify = run_verify_bundle(&out);
    assert_eq!(
        verify.status.code(),
        Some(5),
        "stderr={}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let stdout = stdout_of(&verify);
    assert!(stdout.contains("bundle_policy_missing"), "stdout={stdout}");
}

#[test]
fn verify_bundle_rejects_manifest_hash_mismatch() {
    let (db, out) = verified_store("manifest-tamper");
    assert_eq!(run_export(&db, &out).status.code(), Some(0));

    let mut bundle = read_bundle(&out);
    bundle["manifest"]["content_sha256"] = serde_json::json!("0".repeat(64));
    write_bundle(&out, &bundle);

    let verify = run_verify_bundle(&out);
    assert_eq!(
        verify.status.code(),
        Some(5),
        "stderr={}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let stdout = stdout_of(&verify);
    assert!(
        stdout.contains("manifest_content_sha256_mismatch"),
        "stdout={stdout}"
    );
}

#[test]
fn verify_bundle_reports_a_missing_file_as_a_failed_bundle() {
    let dir = scratch_dir("missing-bundle");
    let bundle = dir.join("does-not-exist.json");

    let verify = run_verify_bundle(&bundle);
    assert_eq!(
        verify.status.code(),
        Some(5),
        "stderr={}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let stdout = stdout_of(&verify);
    assert!(stdout.contains("bundle_unreadable"), "stdout={stdout}");
}

#[test]
fn export_refuses_an_unanchored_store_and_writes_nothing() {
    let dir = scratch_dir("unanchored");
    let db = dir.join("receipts.db");
    let out = dir.join("bundle.json");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store.append(checkpoint()).await.expect("append checkpoint");
        store.append(call()).await.expect("append call");
    });
    drop(store);

    let export = run_export(&db, &out);
    assert_eq!(export.status.code(), Some(5));
    let stderr = String::from_utf8_lossy(&export.stderr);
    assert!(stderr.contains("unanchored"), "stderr={stderr}");
    assert!(!out.exists(), "failed export must not write a bundle");
}
