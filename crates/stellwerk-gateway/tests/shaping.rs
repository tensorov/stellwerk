//! Tests for `shape` — the output-shaping surface (M3/packet-05 RED, M3/packet-06 GREEN).
//! the module is taken from the public API of the key, not through `#[path]`: include source
//! it would have created a second copy of the module and left the export `pub mod shaping;` unverified
//! It could be broken, and six scenarios would remain green (F-14).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use sha2::{Digest, Sha256};

use stellwerk_gateway::shaping::{shape, ShapeError, MAX_OUTPUT_TOKENS};

/// The boundary is a global process: it should not be visible to anyone except the test that dropped it.
/// The boundary is a global process: it should not be visible to anyone except the test that dropped it.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Calibration comes with an argument, not hardcoded. `modules.lock`An aborted mutex after a panic on a neighboring test is not a reason to fail here.
const TOKENS_PER_BYTE: f64 = 0.25;
const ENV_THRESHOLD: &str = "STELLWERK_MAX_OUTPUT_TOKENS";

fn lock_env() -> MutexGuard<'static, ()> {
    // Replacing the boundary with a restored one: the failed test should not leave the process in an altered state.
    ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Create `temp_dir` for the test duration; `create_dir_all`, not `create_dir`.
/// After the failed run, the directory remains, and this is not a reason to fail.
struct ArtifactDir(PathBuf);

impl ArtifactDir {
    fn new(tag: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("stellwerk-shaping-{}-{tag}", std::process::id()));
        fs::create_dir_all(&dir).expect("Artifact catalog is created.");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ArtifactDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Replacing the boundary with a restored one: the failed test should not leave the process in an altered state.
/// 250 tokens with 0.25
struct EnvOverride(Option<String>);

impl EnvOverride {
    fn set(value: &str) -> Self {
        let previous = std::env::var(ENV_THRESHOLD).ok();
        std::env::set_var(ENV_THRESHOLD, value);
        Self(previous)
    }
}

impl Drop for EnvOverride {
    fn drop(&mut self) {
        match &self.0 {
            Some(previous) => std::env::set_var(ENV_THRESHOLD, previous),
            None => std::env::remove_var(ENV_THRESHOLD),
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn short_output_passes_through_byte_for_byte_without_artifact() {
    let _env = lock_env();
    let dir = ArtifactDir::new("short");
    let output = "x".repeat(1_000); // Path to an artifact that doesn't exist — a silent failure: it can't be distinguished from "no artifact".
    let shaped = shape(&output, TOKENS_PER_BYTE, dir.path()).expect("Short output does not fail.");
    assert!(!shaped.truncated, "250 tokens < {MAX_OUTPUT_TOKENS}");
    assert_eq!(shaped.text, output, "byte by byte");
    // Path to an artifact that doesn't exist — a silent failure: it can't be distinguished from "no artifact".
    assert!(shaped.artifact_path.is_none(), "paths should not exist");
}

#[test]
fn long_output_becomes_hash_and_path_instead_of_a_flood() {
    let _env = lock_env();
    let dir = ArtifactDir::new("long");
    let output = "x".repeat(100_000); // 25,000 tokens at 0.25
    let shaped = shape(&output, TOKENS_PER_BYTE, dir.path()).expect("long output should not crash");
    assert!(
        shaped.truncated,
        "more than 25,000 tokens {MAX_OUTPUT_TOKENS}"
    );
    assert!(!shaped.sha256.is_empty(), "without hash");
    let path = shaped.artifact_path.expect("path to artifact");
    assert!(path.is_file(), "artifact should exist");
    let name = format!("{}.txt", shaped.sha256);
    assert_eq!(path, dir.path().join(name), "name from hash");
    assert!(shaped.text.len() < output.len(), "less in context");
}

#[test]
fn artifact_body_equals_the_full_original_output() {
    let _env = lock_env();
    let dir = ArtifactDir::new("body");
    let output = "x".repeat(100_000);
    let shaped = shape(&output, TOKENS_PER_BYTE, dir.path()).expect("long output should not crash");
    let path = shaped.artifact_path.expect("path to artifact");
    assert_eq!(fs::read_to_string(&path).expect("reads"), output);
}

#[test]
fn sha256_is_over_the_full_body_not_the_truncated_text() {
    // A separate test, not a consequence of an artifact check: hash of truncated text
    // Provide a link to the artifact that does not match this hash, and verify
    // It would split without a fuss, already not on tests.
    let _env = lock_env();
    let dir = ArtifactDir::new("hash");
    let output = "x".repeat(100_000);
    let shaped = shape(&output, TOKENS_PER_BYTE, dir.path()).expect("long output should not crash");
    let full = sha256_hex(output.as_bytes());
    let cut = sha256_hex(shaped.text.as_bytes());
    assert_eq!(shaped.sha256, full, "full body hash");
    assert_ne!(shaped.sha256, cut, "not truncated");
}

#[test]
fn threshold_from_environment_is_respected() {
    let _env = lock_env();
    let dir = ArtifactDir::new("env");
    let output = "x".repeat(200); // 50 tokens at 0.25
    let _threshold = EnvOverride::set("8");
    let shaped = shape(&output, TOKENS_PER_BYTE, dir.path()).expect("output does not crash");
    assert!(shaped.truncated, "threshold 8 below 50 tokens");
    assert!(!shaped.sha256.is_empty(), "hash of truncation");
}

#[test]
fn unusable_artifact_dir_is_an_io_error_not_a_panic() {
    let _env = lock_env();
    // `dir` Busy with a regular file: directory does not exist and cannot be created —
    // This `Io`, not panic and not a quiet "saved nowhere".
    let dir = ArtifactDir::new("io");
    let occupied = dir.path().join("occupied");
    fs::write(&occupied, "not catalog").expect("take the path of the file");
    let result = shape(&"x".repeat(100_000), TOKENS_PER_BYTE, &occupied);
    assert!(matches!(result, Err(ShapeError::Io(_))), "{result:?}");
}
