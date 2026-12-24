//! The sandbox: the command must be executed not where the checkout lives.
//!
//! The process is checked by running the real process: the Python tool is executed exactly as it would be executed by packet.
//! No acceptance command is executed at this time —
//! For checking the sandbox, only `git archive`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// `xtask` lies at the root of the repository, not in `crates/`, so it needs to be
/// moved up one level. The extra `parent` was causing the path to exceed the workspace.
fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("scripts")
        .join("packet_replay.py")
}

fn run(args: &[&str]) -> (String, String, bool) {
    let out = Command::new("python3")
        .arg(script())
        .args(args)
        .output()
        .expect("The tool should start.");
    (
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
        out.status.success(),
    )
}

/// The sandbox is built from the real `git archive HEAD`Therefore, the repository is checked on the real
/// The replacement of the sandbox fixture cannot prove anything.
fn make_sandbox() -> PathBuf {
    let (stdout, stderr, ok) = run(&["replay", "--sandbox-only"]);
    assert!(
        ok,
        "The construction of the sandbox must succeed. {}",
        stderr
    );
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("SANDBOX="))
        .map(|l| PathBuf::from(l.trim()))
        .expect("The tool must print the path of the sandbox.")
}

/// `--sandbox-only` Must print the sandbox and leave before the run.
#[test]
fn sandbox_only_stops_before_replay() {
    let (stdout, stderr, ok) = run(&["replay", "--sandbox-only"]);
    assert!(ok, "The sandbox-only task must succeed. {stderr}");
    assert!(
        stdout.contains("SANDBOX="),
        "A path for the sandbox is needed. {stdout}"
    );
    assert!(
        !stdout.contains("RECORDS="),
        "The sandbox-only task should not run the pass. {stdout}"
    );
    let dir = stdout
        .lines()
        .find_map(|l| l.strip_prefix("SANDBOX="))
        .map(PathBuf::from)
        .expect("The path of the sandbox.");
    let _ = std::fs::remove_dir_all(dir);
}

/// Check with cleaning: the fallen assert should not leave the sandbox in /tmp.
fn with_sandbox(f: impl FnOnce(&Path)) {
    let dir = make_sandbox();
    f(&dir);
    let _ = std::fs::remove_dir_all(&dir);
}

/// In the sandbox: `.git`Otherwise, the command can see the history and write it into it.
#[test]
fn sandbox_has_no_git_directory() {
    with_sandbox(|dir| {
        assert!(
            !dir.join(".git").exists(),
            "There should be no .git directory in the sandbox. {}",
            dir.display()
        );
    });
}

/// The sandbox contains a tree of the repository, not an empty directory.
#[test]
fn sandbox_contains_tracked_files() {
    with_sandbox(|dir| {
        assert!(
            dir.join("Cargo.toml").is_file(),
            "The sandbox should have the root workspace. {}",
            dir.display()
        );
        assert!(
            dir.join("crates").is_dir(),
            "Sandbox should have a directory for crates: {}",
            dir.display()
        );
    });
}

/// The sandbox is a separate directory, not a link to the working tree.
#[test]
fn sandbox_is_a_real_directory_not_a_symlink() {
    with_sandbox(|dir| {
        assert!(
            !dir.is_symlink(),
            "The sandbox should not be a link: {}",
            dir.display()
        );
        assert!(
            dir.is_dir(),
            "The sandbox should be a directory: {}",
            dir.display()
        );
    });
}

/// The sandbox is outside the working tree: otherwise, the run can corrupt the sources.
#[test]
fn sandbox_lives_outside_the_working_tree() {
    with_sandbox(|dir| {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .canonicalize()
            .expect("repository");
        assert!(
            !dir.starts_with(&repo),
            "The sandbox {} It turned out inside the repository {}",
            dir.display(),
            repo.display()
        );
    });
}
