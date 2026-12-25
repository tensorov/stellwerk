//! The mutation path toolchain: nightly is set explicitly and only for mutations.
//!
//! `rust-toolchain.toml` Pin 1.99.0 deliberately (commit `e35090e`), and this pin is used.
//! It remains. But `cargo mutants` It requires a nightly build, so the mutant path must be followed.
//! carry `RUSTUP_TOOLCHAIN` itself, not to inherit a stable-pin from a neighboring file
//! (F-91). The environment setup is moved into a function, and the test calls it directly — itself
//! `cargo mutants` It doesn't run.

#[path = "../src/main.rs"]
pub mod xtask;

use std::process::Command;

/// The mutation path is clearly nightly. If the override is removed, the child. `cargo`
/// Re-inherits 1.99.0 from 1.99.0. `rust-toolchain.toml`The gate will go to stable.
#[test]
fn mutation_path_pins_nightly_explicitly() {
    let env = xtask::mutation_env();
    assert!(
        env.contains(&("RUSTUP_TOOLCHAIN", "nightly-2026-10-01")),
        "The mutation path does not set RUSTUP_TOOLCHAIN explicitly: {env:?}"
    );
}

/// Mutation builds do not need debug symbols: every mutant is rebuilt and
/// relinked, so debug info costs time and disk on every incremental build.
#[test]
fn mutation_builds_disable_debug_info() {
    let env = xtask::mutation_env();
    assert!(
        env.contains(&("CARGO_PROFILE_TEST_DEBUG", "0")),
        "mutation path does not disable test debug info: {env:?}"
    );
}

/// The overall path of the gate does not receive RUSTUP_TOOLCHAIN: only mutation remains.
#[test]
fn gate_path_does_not_pin_nightly() {
    let env = xtask::gate_env();
    assert!(
        !env.iter().any(|(key, _)| *key == "RUSTUP_TOOLCHAIN"),
        "The overall path of the gate received RUSTUP_TOOLCHAIN: {env:?}"
    );
}

/// Override indicates the toolchain, not a fictitious name:
/// Otherwise, the pin would be indistinguishable from a typo.
#[test]
fn nightly_toolchain_is_installed() {
    let out = Command::new("rustup")
        .args(["toolchain", "list"])
        .output()
        .expect("rustup should be in the PATH.");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("nightly-2026-10-01"),
        "nightly-2026-10-01 is not installed: {stdout}"
    );
}
