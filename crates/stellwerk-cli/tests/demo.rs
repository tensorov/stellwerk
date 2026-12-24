//! G0 gate: `stellwerk --demo` must exercise the full local path with the
//! fixture Pi, not the operator's Pi binary or token file.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use stellwerk_core::contract::EvidenceKind;
use stellwerk_task::evidence::EvidenceLedger;
use stellwerk_task::ledger_sqlite::SqliteEvidenceLedger;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives two levels below the workspace root")
        .to_path_buf()
}

fn scratch_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "stellwerk-demo-{label}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("demo scratch dir");
    dir
}

fn field<'a>(stdout: &'a str, name: &str) -> Option<&'a str> {
    stdout
        .split_whitespace()
        .find_map(|part| part.strip_prefix(&format!("{name}=")))
}

#[test]
fn demo_runs_without_pi_or_operator_token() {
    let output = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .arg("--demo")
        .current_dir(workspace_root())
        .env_remove("PI_BIN")
        .env_remove("STELLWERK_PI_EXTENSION")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", scratch_dir("home"))
        .output()
        .expect("demo binary should spawn");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("demo verdict=Allow verified=true"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        !stderr.contains("MissingEngine") && !stderr.contains("MissingPiExtension"),
        "demo must not require real Pi: {stderr}"
    );
}

#[test]
fn demo_runs_outside_git_checkout_and_binds_fixture_digest() {
    let cwd = scratch_dir("nogit");
    let home = scratch_dir("nogh-home");
    let output = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .arg("--demo")
        .current_dir(&cwd)
        .env_remove("PI_BIN")
        .env_remove("STELLWERK_PI_EXTENSION")
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", &home)
        .output()
        .expect("demo binary should spawn");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("demo verdict=Allow verified=true"),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        !stderr.contains("MissingAttestationBinding") && !stderr.contains(".git"),
        "demo must not need git: {stderr}"
    );

    let task = field(&stdout, "task")
        .expect("demo prints task id")
        .to_owned();
    let store = field(&stdout, "store").expect("demo prints store path");
    let ledger_path = field(&stdout, "ledger").expect("demo prints ledger path");
    let ledger = SqliteEvidenceLedger::open(Path::new(ledger_path)).expect("open demo ledger");
    let entries = ledger.entries(&task);
    let attestation = entries
        .iter()
        .find(|entry| entry.kind == EvidenceKind::ToolAttestation)
        .expect("demo must append a ToolAttestation");
    let fixture = include_str!("../examples/pi-fixture.sh");
    let expected = format!("demo:{:x}", Sha256::digest(fixture.as_bytes()));
    assert_eq!(
        attestation.commit_sha.as_ref().map(|sha| sha.0.as_str()),
        Some(expected.as_str()),
        "demo commit binding must name the fixture digest"
    );

    let verified = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .args(["verify", "--store", store, &task, "--strict"])
        .current_dir(&cwd)
        .env_remove("XDG_CONFIG_HOME")
        .env("HOME", &home)
        .output()
        .expect("verify binary should spawn");
    let verify_stdout = String::from_utf8_lossy(&verified.stdout);
    let verify_stderr = String::from_utf8_lossy(&verified.stderr);
    assert_eq!(
        verified.status.code(),
        Some(0),
        "stdout: {verify_stdout}\nstderr: {verify_stderr}"
    );
    assert!(
        verify_stdout.contains("verified"),
        "stdout: {verify_stdout}\nstderr: {verify_stderr}"
    );
}
