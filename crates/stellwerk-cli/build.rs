//! Embed the source revision in `stellwerk --version`.
//!
//! A release archive contains binaries only, so the revision cannot be read at
//! run time. `STELLWERK_GIT_SHA` overrides the derivation for builders without
//! a git checkout; absence stays explicit as `unknown`, never an invented sha.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-env-changed=STELLWERK_GIT_SHA");
    let manifest_dir = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by cargo"),
    );
    let sha = env::var("STELLWERK_GIT_SHA")
        .ok()
        .filter(|value| valid_sha(value))
        .or_else(|| git_sha(&manifest_dir))
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=STELLWERK_GIT_SHA={sha}");
}

fn valid_sha(value: &str) -> bool {
    (7..=64).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn git_sha(manifest_dir: &PathBuf) -> Option<String> {
    watch_git_state(manifest_dir);
    let output = Command::new("git")
        .arg("-C")
        .arg(manifest_dir)
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    valid_sha(&sha).then_some(sha)
}

fn watch_git_state(manifest_dir: &PathBuf) {
    for query in ["HEAD", "packed-refs"] {
        watch_git_path(manifest_dir, &["rev-parse", "--git-path", query]);
    }
    if let Some(reference) = git_output(manifest_dir, &["symbolic-ref", "-q", "HEAD"]) {
        if reference.starts_with("refs/") && !reference.contains("..") {
            watch_git_path(manifest_dir, &["rev-parse", "--git-path", &reference]);
        }
    }
}

fn watch_git_path(manifest_dir: &PathBuf, args: &[&str]) {
    let Some(path) = git_output(manifest_dir, args) else {
        return;
    };
    let path = PathBuf::from(path);
    let path = if path.is_absolute() {
        path
    } else {
        manifest_dir.join(path)
    };
    println!("cargo:rerun-if-changed={}", path.display());
}

fn git_output(manifest_dir: &PathBuf, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(manifest_dir)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let value = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!value.is_empty()).then_some(value)
}
