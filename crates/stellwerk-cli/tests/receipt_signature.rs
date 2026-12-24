//! P2: strict/lenient receipt signature verification and key management.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use stellwerk_core::contract::{Event, EventRisk, EventSource};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::receipt::{
    sign_call_event, write_anchor, ReceiptSigningKey, TrustedKeyStore, GENESIS_PREV,
    SIGNATURE_FIELD,
};

fn scratch_dir(name: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "sw-receipt-sig-{name}-{}-{seq}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn unsigned_call() -> Event {
    let mut payload = BTreeMap::new();
    for (key, value) in [
        ("task_id", "task-1"),
        ("tool", "read"),
        ("module", "fs"),
        ("status", "succeeded"),
        ("interactive", "false"),
        ("output_sha256", "abc"),
    ] {
        payload.insert(key.to_owned(), value.to_owned());
    }
    Event {
        id: "task-1-call-00000000".to_owned(),
        source: EventSource::System,
        event_type: "run.call".to_owned(),
        actor: "module".to_owned(),
        workspace: Some("/tmp/work".to_owned()),
        risk: EventRisk::NotApplicable,
        payload,
        ts: "2026-12-09T00:00:00Z".to_owned(),
    }
}

fn signed_call(home: &Path) -> (Event, ReceiptSigningKey, String) {
    let key_path = home.join("receipt.key");
    let key = ReceiptSigningKey::generate(&key_path).expect("generate key");
    let store = TrustedKeyStore::new(home.join(".local/share/stellwerk/keys"));
    let (kid, _) = store.register(&key.public_key()).expect("register key");
    let mut event = unsigned_call();
    sign_call_event(&mut event, GENESIS_PREV, &key).expect("sign call");
    (event, key, kid)
}

fn write_store(dir: &Path, event: Event) -> PathBuf {
    let db = dir.join("receipts.db");
    let store = SqliteStore::open(&db).expect("open store");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        store.append(event).await.expect("append event");
        write_anchor(&store, "task-1").await.expect("anchor");
    });
    db
}

fn verify(home: &Path, db: &Path, extra: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stellwerk"));
    command
        .arg("verify")
        .arg("--store")
        .arg(db)
        .arg("task-1")
        .args(extra)
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", home);
    command.output().expect("verify binary")
}

fn assert_failed(output: &Output, needle: &str) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(5),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(stdout.contains("task-1-call-00000000"), "stdout={stdout}");
    assert!(
        stdout.contains(needle) || stderr.contains(needle),
        "stdout={stdout}\nstderr={stderr}"
    );
}

#[test]
fn good() {
    let dir = scratch_dir("good");
    let home = scratch_dir("good-home");
    let (event, _key, kid) = signed_call(&home);
    assert_eq!(
        event.payload.get("kid").map(String::as_str),
        Some(kid.as_str())
    );
    let db = write_store(&dir, event);
    let output = verify(&home, &db, &["--strict"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(stdout.contains("verified task-1"), "stdout={stdout}");
}

#[test]
fn bad_signature() {
    let dir = scratch_dir("bad-sig");
    let home = scratch_dir("bad-sig-home");
    let (mut event, _key, _kid) = signed_call(&home);
    let signature = event.payload.get_mut(SIGNATURE_FIELD).expect("signature");
    let replacement = if signature.starts_with('0') { "1" } else { "0" };
    signature.replace_range(0..1, replacement);
    let db = write_store(&dir, event);
    assert_failed(&verify(&home, &db, &["--strict"]), "bad_signature");
}

#[test]
fn unknown_kid() {
    let dir = scratch_dir("unknown-kid");
    let home = scratch_dir("unknown-kid-home");
    let (mut event, _key, _kid) = signed_call(&home);
    event
        .payload
        .insert("kid".to_owned(), "0000000000000000".to_owned());
    let db = write_store(&dir, event);
    assert_failed(&verify(&home, &db, &["--strict"]), "KeyMissing");
}

#[test]
fn missing_key() {
    let dir = scratch_dir("missing-key");
    let home = scratch_dir("missing-key-home");
    let key_path = home.join("receipt.key");
    let key = ReceiptSigningKey::generate(&key_path).expect("generate key");
    let mut event = unsigned_call();
    sign_call_event(&mut event, GENESIS_PREV, &key).expect("sign call");
    let db = write_store(&dir, event);
    assert_failed(&verify(&home, &db, &["--strict"]), "KeyMissing");
}

#[test]
fn tampered_payload() {
    let dir = scratch_dir("tampered");
    let home = scratch_dir("tampered-home");
    let (mut event, _key, _kid) = signed_call(&home);
    event
        .payload
        .insert("status".to_owned(), "failed".to_owned());
    let db = write_store(&dir, event);
    assert_failed(&verify(&home, &db, &["--strict"]), "bad_signature");
}

#[test]
fn lenient_unsigned() {
    let dir = scratch_dir("lenient");
    let home = scratch_dir("lenient-home");
    let db = write_store(&dir, unsigned_call());
    let output = verify(&home, &db, &["--lenient"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("UNSIGNED task-1-call-00000000"),
        "stdout={stdout}"
    );
    assert!(stdout.contains("verified task-1"), "stdout={stdout}");
}

#[test]
fn strict_rejects_unsigned() {
    let dir = scratch_dir("strict-unsigned");
    let home = scratch_dir("strict-unsigned-home");
    let db = write_store(&dir, unsigned_call());
    assert_failed(&verify(&home, &db, &["--strict"]), "unsigned");
}
