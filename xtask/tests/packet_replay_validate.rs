//! Command semantics `cargo test`: Positional filter against the target's name.
//!
//! The process is checked for execution: the Python module is run exactly as it would be by packet-10.
//! No acceptance commands are executed.
//! The tool only parses the string and prints the verdict.

use std::path::{Path, PathBuf};
use std::process::Command;

/// `xtask` It lies at the root of the repository, not in `crates/`the directory.
/// Therefore, it should be moved up to the next level. `parent` This extra step would exceed the workspace boundaries.
/// `xtask` It lies at the root of the repository, not in `crates/`the directory.
/// Therefore, it should be moved up to the next level. `parent` This extra step would exceed the workspace boundaries.
/// `xtask` It lies at the root of the repository, not in `crates/`the directory.
/// Therefore, it should be moved up to the next level. `parent` This extra step would exceed the workspace boundaries.
/// `xtask` It lies at the root of the repository, not in `crates/`the directory.
/// Therefore, it should be moved up to the next level. `parent` This extra step would exceed the workspace boundaries.
/// `xtask` It lies at the root of the repository, not in `crates/`the directory.
/// Therefore, it should be moved up to the next level. `parent` This extra step would exceed the workspace boundaries.
/// `xtask` It lies at the root of the repository, not in `crates/`the directory.
/// Therefore, it should be moved up to the next level. `parent` This extra step would exceed the workspace boundaries.
fn script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("root workspace")
        .join("scripts/packet_replay.py")
}

fn run(args: &[&str]) -> (String, String, bool) {
    let out = Command::new("python3")
        .arg(script())
        .args(args)
        .output()
        .expect("The script should run.");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.success(),
    )
}

/// Fixture directory, property for each test: name is taken from the name of the stream in the Cargo manifest.
/// The test runs. The common directory would mean parallel tests overwrite fixtures.
/// They run directly against each other during the run.
/// Fixture directory, property for each test: name is taken from the name of the stream in the Cargo manifest.
/// The test runs. The common directory would mean parallel tests overwrite fixtures.
/// They run directly against each other during the run.
/// Fixture directory, property for each test: name is taken from the name of the stream in the Cargo manifest.
/// The test runs. The common directory would mean parallel tests overwrite fixtures.
/// They run directly against each other during the run.
fn fixture() -> PathBuf {
    let tag = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .replace("::", "-");
    let dir = std::env::temp_dir().join(format!("stellwerk-replay-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".sisyphus/plans")).expect("The fixture directory.");
    dir
}

fn write_packet(dir: &Path, milestone: &str, name: &str, body: &str) {
    let p = dir.join(format!(".sisyphus/plans/{milestone}")).join(name);
    std::fs::create_dir_all(p.parent().unwrap()).expect("milestone dir");
    std::fs::write(&p, body).expect("The package is listed.");
}

// INFRA/packet-09 — semantics of cargo test: filter ≠ target, aggregation.
// ═══════════════════════════════════════════════════════════════════════════

/// Run the tool in a mode. `validate` And return stdout: none of the commands are run at this point.
/// It is not executed, only the parsing and semantics are checked.
/// Run the tool in a mode. `validate` And return stdout: none of the commands are run at this point.
/// It is not executed, only the parsing and semantics are checked.
/// Run the tool in a mode. `validate` And return stdout: none of the commands are run at this point.
/// It is not executed, only the parsing and semantics are checked.
fn validate(command: &str) -> String {
    let dir = fixture();
    write_packet(
        &dir,
        "M1",
        "packet-probe.md",
        &format!("# packet-probe\ngoal: GREEN\ntest: {command}\n"),
    );
    let (stdout, stderr, ok) = run(&["validate", "--root", dir.to_str().unwrap()]);
    // stderr in the message is mandatory: without it, the diagnosis "doesn't work" appears
    // identical both when parsing a broken error and when the `cargo metadata` fails.
    assert!(
        ok,
        "validate should run: stdout={} stderr={}",
        stdout, stderr
    );
    stdout
}

/// Classify the string: find `CLASS=StringClassification` in the output aggregator.
/// Classify the string: find `CLASS=StringClassification` in the output aggregator.
#[test]
fn positional_filter_is_not_a_target() {
    let out = validate("cargo test -p stellwerk-registry measure");
    assert!(out.contains("VALID_COMMAND"), "command is valid: {}", out);
    assert!(
        out.contains("FILTER=measure"),
        "measure should be marked as FILTER: {}",
        out
    );
    assert!(
        !out.contains("TARGET=measure"),
        "Positional word should not become TARGET: {}",
        out
    );
}

/// b. `--test workspace_policy` It is checked via cargo metadata.
/// b. `--test workspace_policy` It is checked via cargo metadata.
#[test]
fn test_target_is_validated_against_metadata() {
    let out = validate("cargo test -p stellwerk-core --test workspace_policy");
    assert!(out.contains("VALID_COMMAND"), "The goal exists: {}", out);
    assert!(
        out.contains("TARGET=workspace_policy"),
        "The goal name is extracted from --test: {}",
        out
    );
}

/// c. Non-existent package → INVALID_PACKAGE.
/// c. Non-existent package → INVALID_PACKAGE.
#[test]
fn nonexistent_package_is_invalid_package() {
    let out = validate("cargo test -p stellwark-nope --test anything");
    assert!(
        out.contains("INVALID_PACKAGE"),
        "Expected INVALID_PACKAGE: {}",
        out
    );
}

/// d. Non-existent target → INVALID_TARGET.
/// d. Non-existent target → INVALID_TARGET.
#[test]
fn nonexistent_target_is_invalid_target() {
    let out = validate("cargo test -p stellwerk-core --test nope_no_such_target");
    assert!(
        out.contains("INVALID_TARGET"),
        "Expected INVALID_TARGET: {}",
        out
    );
}

/// e. The results are summed, not overwritten.
/// k. Skipping the sandbox and shell → UNSUPPORTED_COMMAND.
#[test]
fn shell_and_escape_attempts_are_unsupported() {
    for hostile in [
        "cargo test | tee log",
        "cargo test && rm -rf /",
        "cargo test; whoami",
        "bash -c 'cargo test'",
        "sh -c cargo",
        "python3 scripts/plan-lint.py",
        "just check",
        "cargo test --manifest-path ../other/Cargo.toml",
        "cargo test --config net.offline=true",
        "cargo test --target-dir /tmp/elsewhere",
        "cargo test -Z unstable-options",
    ] {
        let out = validate(hostile);
        assert!(
            out.contains("UNSUPPORTED_COMMAND"),
            "Should be rejected. `{hostile}`Received: {}",
            out
        );
    }
}
