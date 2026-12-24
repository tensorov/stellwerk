//! Acceptance coverage for the user-facing `guard` / `undo` commands.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sw-guard-cli-{name}-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn run_with_stdin(args: &[&str], stdin: &str) -> Output {
    // Guard `ask` now prepares a runtime approval. Keep its synthetic store and
    // inbox out of the repository so the test leaves no `.stellwerk` artifact.
    let env_root = scratch("env");
    let mut child = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .args(args)
        .env("STELLWERK_DB", env_root.join("tasks.sqlite"))
        .env("STELLWERK_INBOX", env_root.join("inbox"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn stellwerk");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(stdin.as_bytes())
        .expect("write stdin");
    drop(child.stdin.take());
    child.wait_with_output().expect("wait for stellwerk")
}

fn run(args: &[&str]) -> Output {
    run_with_stdin(args, "")
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

fn assert_success(output: &Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn guard_ask_denies_and_accepts_destructive_commands() {
    let root = scratch("ask-deny");
    let workspace = root.join("ws");
    let state = root.join("state");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("gone.txt"), "gone").expect("gone");

    let denied = run_with_stdin(
        &[
            "guard",
            "--workspace",
            path_str(&workspace),
            "--state-dir",
            path_str(&state),
            "--mode",
            "ask",
            "--",
            "rm",
            "-rf",
            "gone.txt",
        ],
        "n\n",
    );
    let out = stdout(&denied);
    assert_eq!(denied.status.code(), Some(3), "stdout: {out}");
    assert!(
        out.contains("denied: destructive command was not run"),
        "{out}"
    );
    assert!(out.contains("guard.rm_rf"), "{out}");
    assert!(workspace.join("gone.txt").exists());

    let root = scratch("ask-accept");
    let workspace = root.join("ws");
    let state = root.join("state");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("gone.txt"), "gone").expect("gone");

    let accepted = run_with_stdin(
        &[
            "guard",
            "--workspace",
            path_str(&workspace),
            "--state-dir",
            path_str(&state),
            "--mode",
            "ask",
            "--",
            "rm",
            "-rf",
            "gone.txt",
        ],
        "yes\n",
    );
    let out = stdout(&accepted);
    assert_eq!(accepted.status.code(), Some(0), "stdout: {out}");
    assert!(out.contains("confirmed: continuing"), "{out}");
    assert!(out.contains("changed: deleted gone.txt"), "{out}");
    assert!(!workspace.join("gone.txt").exists());
}

#[test]
fn guard_and_undo_cli_roundtrip_and_dry_run() {
    let root = scratch("roundtrip");
    let workspace = root.join("ws");
    let state = root.join("state");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("keep.txt"), "old keep").expect("keep");
    fs::write(workspace.join("gone.txt"), "gone").expect("gone");
    fs::write(workspace.join("old-name.txt"), "same bytes").expect("rename");

    let guarded = run(&[
        "guard",
        "--workspace",
        path_str(&workspace),
        "--state-dir",
        path_str(&state),
        "--mode",
        "warn",
        "--",
        "sh",
        "-c",
        "printf new > keep.txt; rm gone.txt; mv old-name.txt new-name.txt; printf created > added.txt",
    ]);
    assert_success(&guarded);
    let out = stdout(&guarded);
    assert!(out.contains("changed: created added.txt"), "{out}");
    assert!(out.contains("modified keep.txt"), "{out}");
    assert!(out.contains("deleted gone.txt"), "{out}");
    assert!(
        out.contains("renamed old-name.txt -> new-name.txt"),
        "{out}"
    );
    let snapshot = out
        .lines()
        .find_map(|line| line.strip_prefix("snapshot: "))
        .expect("snapshot id line")
        .to_owned();
    assert!(
        out.contains(&format!("undo: stellwerk undo --to {snapshot}")),
        "{out}"
    );

    let dry_run = run(&[
        "undo",
        "--workspace",
        path_str(&workspace),
        "--state-dir",
        path_str(&state),
        "--to",
        &snapshot,
        "--dry-run",
    ]);
    assert_success(&dry_run);
    let dry_out = stdout(&dry_run);
    assert!(
        dry_out.contains("dry-run: would restore snapshot"),
        "{dry_out}"
    );
    assert!(dry_out.contains("delete added.txt"), "{dry_out}");
    assert!(workspace.join("added.txt").exists());
    assert_eq!(
        fs::read_to_string(workspace.join("keep.txt")).expect("keep"),
        "new"
    );

    let undone = run(&[
        "undo",
        "--workspace",
        path_str(&workspace),
        "--state-dir",
        path_str(&state),
        "--to",
        &snapshot,
    ]);
    assert_success(&undone);
    assert!(!workspace.join("added.txt").exists());
    assert!(!workspace.join("new-name.txt").exists());
    assert_eq!(
        fs::read_to_string(workspace.join("keep.txt")).expect("keep"),
        "old keep"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("gone.txt")).expect("gone"),
        "gone"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("old-name.txt")).expect("rename"),
        "same bytes"
    );
}

#[test]
fn guard_timeout_flag_is_enforced() {
    let root = scratch("timeout");
    let workspace = root.join("ws");
    let state = root.join("state");
    fs::create_dir_all(&workspace).expect("workspace");
    fs::write(workspace.join("a.txt"), "a").expect("a");

    let started = Instant::now();
    let timed_out = run(&[
        "guard",
        "--workspace",
        path_str(&workspace),
        "--state-dir",
        path_str(&state),
        "--mode",
        "warn",
        "--timeout",
        "1",
        "--",
        "sh",
        "-c",
        "sleep 5",
    ]);
    let out = format!(
        "{}{}",
        stdout(&timed_out),
        String::from_utf8_lossy(&timed_out.stderr)
    );
    assert!(!timed_out.status.success(), "{out}");
    assert!(out.contains("timeout"), "{out}");
    assert!(started.elapsed() < Duration::from_secs(4));
}
