//! Integration tests for CLI xtask check the return code, not the text.
//!
//! Why a separate file, not a test in `main.rs`: `main.rs` is a trusted base, and
//! the predicate lives there, cannot check the wrapper.
//!
//! Codes are accepted as "non-zero", not a specific number: `cargo test`
//! Returns 101, 1, or 4 depending on what broke it. Therefore,
//! The refusal is detected by the marker from stderr, taken literally from the refusal branch.
//! `main.rs`The table row holds the positive meaning of the session. `cargo` It doesn't depend on which number was chosen this week.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The row in the table carries the entire positive meaning of the session.
///
/// Before, there was a name of a different task ().`red-gate-session-failure`It was red.
/// Only the RED packets were accepted end-to-end, and it expired exactly at the moment of merging:
/// F-26 on `session_contract`After F-31, then `session_failure`This is currently
/// The own gate tool: red always, independently of the packet
/// Now in the middle.
const POSITIVE_FIXTURE: &str = "red-gate-red-fixture";

/// Markers of refusals — literally from `main.rs`, one for each reason.
const GREEN_IS_NOT_RED: &str = "test green";
const NOT_BUILT: &str = "didn't assemble";
const CRASHED: &str = "failed to execute";

/// Working directory of child `cargo` — root workspace, as real
/// `cargo xtask` Use an alias. Otherwise, permission `-p` Depends on where the test is run.
/// The test is started.
fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask has a parent — the root workspace")
        .to_path_buf()
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .current_dir(workspace_root())
        .output()
        .unwrap_or_else(|err| panic!("xtask could not be started {args:?}: {err}"))
}

/// The return code. `Some(0)` Success, `Some(n)` Refusal; absence of code meant
/// that the process was killed by a signal, and this is not a result of a gate.
fn code(args: &[&str]) -> i32 {
    run(args)
        .status
        .code()
        .expect("xtask should not terminate with a signal")
}

fn assert_not_unknown(out: &Output, task: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Unknown task"),
        "line {task:?} not found in the table: {stderr}"
    );
}

fn assert_reason(out: &Output, marker: &str) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(marker), "refusal is not named: {stderr}");
}

/// The precondition for each positive assertion: the string
/// `POSITIVE_FIXTURE` must be red immediately, otherwise the gate has nothing to do.
/// Confirm.
///
/// It is called and runs from the same test to make the insurance visible by name.
/// End-to-end acceptance, — and because each positive test passes, it cannot be skipped.
/// Independently of the order and flow in which harness runs the tests.
/// Here, a vacant success is forbidden: it looks like a sure proof.
/// It does not prove anything.
fn assert_positive_fixture_is_red() {
    let out = run(&[POSITIVE_FIXTURE]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    match out.status.code() {
        Some(0) => {}
        Some(_) if stderr.contains(GREEN_IS_NOT_RED) => panic!(
            "instrument {POSITIVE_FIXTURE:?} reported itself green — it must fall always. \
             It cannot be weakened: the gate then certifies the passage, and the wrapper, which is better without it. \
             The reason for the refusal: {stderr}"
        ),
        Some(_) if stderr.contains(NOT_BUILT) => panic!(
            "The binary parser fails on a line. {POSITIVE_FIXTURE:?} It does not assemble — RED-fixtures are missing. \
             No. Re-calibrate the session; you cannot pass here without it. Output: {stderr}"
        ),
        Some(_) if stderr.contains(CRASHED) => {
            panic!("The child cargo for {POSITIVE_FIXTURE:?} has not been fulfilled: {stderr}")
        }
        other => panic!(
            "unexpected code {other:?} under a positive fixture {POSITIVE_FIXTURE:?}. \
             If the line falls out of the table, it will trigger the \"unknown task\" branch and the session. \
             It will fall apart without effort. {stderr}"
        ),
    }
}

#[test]
fn unknown_task_exits_2() {
    for name in ["rm-rf-slash", "red-gate-", "red-gate-session-contract2"] {
        assert_eq!(code(&[name]), 2, "Unknown task {name:?} Should give 2");
    }
}

#[test]
fn no_arguments_exits_2() {
    let out = run(&[]);
    assert_eq!(out.status.code(), Some(2));
    // The hint must be assembled from both tables, otherwise Red-Gate cannot be discovered.
    let stderr = String::from_utf8_lossy(&out.stderr);
    for expected in [
        "worker-tests",
        "gate",
        "red-gate-session-contract",
        "red-gate-session-failure",
        "red-gate-permission",
        "mutation-api",
    ] {
        assert!(
            stderr.contains(expected),
            "The hint is silent about {expected:?}: {stderr}"
        );
    }
}

/// The hint must be exactly the name of the column in the table: cut or
/// substitution of the neighboring name — the same class of defect as "similar names".
#[test]
fn lookup_does_not_accept_neighbouring_names() {
    for name in [
        "RED-GATE-SESSION",
        "red-gate-session ",
        "red-gate-session-failure2",
    ] {
        assert_eq!(
            code(&[name]),
            2,
            "{name:?} Should not approach the row of the table"
        );
    }
}

/// Positive fixture against the silent curse.
///
/// Why is it needed. The RED-binary, encapsulated in a test, decays at the same time as the package turns green.
/// — This is a normal direction in this repository.
/// Movement, because this is the TDD cycle: RED is written to turn green.
/// Without insurance, the next person sees the fallen suitcase, makes the conclusion that
/// the cover broke, and softens the exact check that caught him.
///
/// This is also the case here: `red-gate-session-contract` It was red at the time of writing:
/// The module 3-12a turned green, the wrapper honestly refused, and the fall looked like a bug in (F-26). Therefore, the insurance must activate before the positive test is based on the fixture, and not to pass.
/// 2. Therefore, the insurance must activate before the positive test is based on the fixture, and not to pass.
/// 3. Therefore, the insurance must activate before the positive test is based on the fixture, and not to pass.
/// End-to-end acceptance.
#[test]
fn red_fixture_instrument_is_red() {
    assert_positive_fixture_is_red();
}

#[test]
fn red_gate_over_red_binary_exits_zero() {
    assert_positive_fixture_is_red();
    assert_eq!(code(&[POSITIVE_FIXTURE]), 0);
}

#[test]
fn red_gate_rejects_green_binary() {
    // `permission` Green. Wrapper, confirming drop where the test fails.
    // Passes, more dangerous than lack of wrapper: it turns a green set into
    // "evidence" of the RED package. Therefore, green must give a refusal.
    //
    // Checked and the reason for refusal, not just its presence: "not found" also gives a non-zero code, and without this assertion, the test would have been satisfied.
    // Without this assertion, the test would have been satisfied.
    // Without this wrapper, tables are not present at all.
    let out = run(&["red-gate-permission"]);
    assert_ne!(
        out.status.code(),
        Some(0),
        "The green binary should not pass the RED gate"
    );
    assert_not_unknown(&out, "red-gate-permission");
    assert_reason(&out, GREEN_IS_NOT_RED);
}

/// Strings that were RED and became GREEN must continue to refuse — and must do so as green, not as "not found".
/// This is not a dead weight: as long as strings are in the table, they fix that the wrapper is green.
///
/// This is not a dead weight: as long as strings are in the table, they fix that the wrapper is green.
/// "pozel'nevo" differs from "skomano" by a color change. The screenshot on 2026-09-29 shows both 4.
/// A marker "test green". If the wrapper ever loosens to a stamp, the test will fail here, not on a different package.
/// The fixture must be red: the argument is passed to a string that already returns a refusal, but does not prove anything about the transfer.
#[test]
fn rows_over_now_green_binaries_refuse() {
    for row in ["red-gate-session-contract", "red-gate-session"] {
        let out = run(&[row]);
        assert_ne!(
            out.status.code(),
            Some(0),
            "{row:?} It turns green and should refuse, not certify success"
        );
        assert_not_unknown(&out, row);
        assert_reason(&out, GREEN_IS_NOT_RED);
    }
}

/// Invariant in the `main.rs` header: nothing from `argv` reaches the child process.
/// If an extra flag were redirected, Cargo would crash on an unknown argument
/// at the `--no-run` step, resulting in a non-zero code — as expected.
///
/// The fixture must be red: the argument is passed to a string that already returns a refusal, but does not prove anything about the transfer.
/// The fixture must be red: the argument is passed to a string that already returns a refusal, but does not prove anything about the transfer.
#[test]
fn extra_argument_is_not_forwarded_to_the_child() {
    assert_positive_fixture_is_red();
    assert_eq!(code(&[POSITIVE_FIXTURE, "--exec=/bin/false"]), 0);
}

/// The code is tested, not the text: if "proof of failure" could become stdout,
/// the text would have to be parsed — and parsing errors would become successes.
/// The table row would then have to be found, otherwise, an empty stdout would result.
/// The gate would not be silent, but it would not run.
///
/// All three outcomes are covered: green rejection, yellow rejection, and red rejection.
#[test]
fn red_gate_writes_nothing_to_stdout() {
    for args in [
        [POSITIVE_FIXTURE].as_slice(),
        ["red-gate-permission"].as_slice(),
        ["red-gate-session-contract"].as_slice(),
    ] {
        let out = run(args);
        assert!(
            out.stdout.is_empty(),
            "{args:?} It wrote in stdout: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert_not_unknown(&out, args[0]);
    }
}

/// It tests here, not in `tests/ledger_encoding.rs`because the task starts itself
/// `cargo test -p xtask --test ledger_encoding`Check "task exists" inside the checked binary, which leads to recursion: the task started the run that started the task. Symptom: the cargo semaphore hangs, not a crash.
/// The task started the run that started the task.
/// The task started the run that started the task.
#[test]
fn ledger_encoding_task_is_known_and_passes() {
    let out = run(&["ledger-encoding"]);
    assert_not_unknown(&out, "ledger-encoding");
    assert_eq!(
        code(&["ledger-encoding"]),
        0,
        "The task should end with success: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// Measurement of the entire goal is replaced, the real `cargo mutants` in the test — only the measurement.
/// The real is only replaced: the artifact analysis, the path, and the return code.
const STUB: &str = r#"#!/bin/sh
out=
prev=
for a in "$@"; do
  if [ "$prev" = "--output" ]; then out=$a; fi
  prev=$a
done
printf '%s\n' "$*" > "$STUB_DIR/argv"
if [ -f "$STUB_DIR/outcomes.json" ]; then
  mkdir -p "$out/mutants.out"
  cp "$STUB_DIR/outcomes.json" "$out/mutants.out/outcomes.json"
fi
echo "Mutants: the row of the child process in stdout"
echo "End-to-end acceptance of the child process's stderr line." >&2
exit CODETAIL
"#;

/// cargo-mutants 27.1.0 does not create the parent of `--output`: it fails with
/// `create output parent directory "target/mutants/...": No such file or directory`
/// on a clean runner where `target/mutants` is absent.
const STUB_STRICT_PARENT: &str = r#"#!/bin/sh
out=
prev=
for a in "$@"; do
  if [ "$prev" = "--output" ]; then out=$a; fi
  prev=$a
done
parent=$(dirname "$out")
if [ ! -d "$parent" ]; then
  echo "Error: create output parent directory \"$out\"" >&2
  echo "    No such file or directory (os error 2)" >&2
  exit 1
fi
printf '%s\n' "$*" > "$STUB_DIR/argv"
if [ -f "$STUB_DIR/outcomes.json" ]; then
  mkdir -p "$out/mutants.out"
  cp "$STUB_DIR/outcomes.json" "$out/mutants.out/outcomes.json"
fi
echo "Mutants: the row of the child process in stdout"
echo "End-to-end acceptance of the child process's stderr line." >&2
exit CODETAIL
"#;

/// Temporary fixture catalog: also known as xtask working directory, so artifacts are written
/// inside the sandbox. Counter required: tests run in parallel and would erase artifacts.
fn sandbox() -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("xtask-mutation-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("The fixture directory is created.");
    dir
}

/// Fixture for cargo-mutants 27.1.0: five level counters plus nested
/// object, to verify the top-level disassembly on a different field. `outcomes`, the shield is called
fn outcomes(total: u64, caught: u64, missed: u64, timeout: u64, unviable: u64) -> String {
    format!(
        r#"{{"outcomes": [{{"scenario": {{"Build": {{"process_status": "Success"}}}},
             "summary": "Unviable"}}],
             "total_mutants": {total}, "caught": {caught}, "missed": {missed},
             "timeout": {timeout}, "unviable": {unviable}, "success": 0,
             "cargo_mutants_version": "27.1.0"}}"#
    )
}

fn run_with_stub(args: &[&str], dir: &Path, artifact: &str, tool_exit: i32) -> Output {
    run_with_stub_env(args, dir, artifact, tool_exit, &[])
}

fn run_with_stub_env(
    args: &[&str],
    dir: &Path,
    artifact: &str,
    tool_exit: i32,
    envs: &[(&str, &str)],
) -> Output {
    use std::os::unix::fs::PermissionsExt;
    // : the program name is found in the PATH `cargo-mutants`, but not `cargo`, the script is executed.
    // The process xtask, which does not inherit the modified PATH, but rather `cargo`receiving
    // He searches for a subcommand in his environment. `cargo-mutants` It's already there.
    let stub = dir.join("cargo-mutants");
    let body = STUB.replace("CODETAIL", &tool_exit.to_string());
    std::fs::write(&stub, body).expect("The stub is written.");
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(&stub, mode).expect("The stub is executable.");
    if !artifact.is_empty() {
        let fixture = dir.join("outcomes.json");
        std::fs::write(fixture, artifact).expect("The fixture is written.");
    }
    let host = std::env::var("PATH").unwrap_or_default();
    let path = format!("{}:{host}", dir.display());
    Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(args)
        .current_dir(dir)
        .env("PATH", path)
        .env("STUB_DIR", dir)
        .env_remove("STELLWERK_MUTATION_SHARD")
        .envs(envs.iter().copied())
        .output()
        .unwrap_or_else(|err| panic!("xtask could not be started {args:?}: {err}"))
}

/// Return code. Absence of a code would mean the process was killed by a signal, and that's not a gate.
fn code_of(out: &Output) -> i32 {
    out.status
        .code()
        .expect("The xtask is not killed by a signal.")
}

/// Measurement was successful even when the tool returned 1: this is the verdict, not a failure.
/// Numbers — 2026-10-04 at the stellwerk-gateway (269 / 71 / 177 / 0 / 21 = 28.63%),
/// meaning it is obviously below the threshold of 75.
#[test]
fn mutation_run_exits_zero_on_fail_verdict() {
    let dir = sandbox();
    let artifact = outcomes(269, 71, 177, 0, 21);
    let out = run_with_stub(&["mutation-run"], &dir, &artifact, 1);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.is_empty(),
        "The stdout of the wrapper is empty. {stdout}"
    );
}

/// There is no artifact — the measurements were not recorded: a code of 0 would indicate an uncompleted task.
#[test]
fn mutation_run_refuses_unfinished_measurement() {
    let dir = sandbox();
    let out = run_with_stub(&["mutation-run"], &dir, "", 1);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(code_of(&out), 0, "{stderr}");
    assert!(stderr.contains("no outcomes.json"), "{stderr}");
}
/// Almost there — PASS: integer comparison, "exactly 75%" should not
/// turn into FAIL due to 75.00000000000001 in f64. 3/4 = 75.00%.
#[test]
fn mutation_tasks_pass_exactly_at_threshold() {
    let dir = sandbox();
    let out = run_with_stub(&["mutation-task"], &dir, &outcomes(4, 3, 0, 1, 0), 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    assert!(stderr.contains("PASS"), "The PASS is not named. {stderr}");
    let argv = std::fs::read_to_string(dir.join("argv")).expect("The argv writes the stub.");
    assert!(
        argv.contains("stellwerk-task"),
        "The measured credit of a foreign process is measured. {argv}"
    );
}

/// Below the threshold, the verdict is encoded with a non-zero code — unlike the same measurement with FAIL, which yields 0.74/100 = 74.00. `mutation-run`, where
/// Below the threshold of 75.% Zero viable — a separate state: a code of 0 and a verdict of N/A, not PASS. "No viable options."
#[test]
fn mutation_tasks_fail_below_threshold() {
    let dir = sandbox();
    let out = run_with_stub(&["mutation-task"], &dir, &outcomes(100, 74, 26, 0, 0), 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(code_of(&out), 0, "74% Below 75: {stderr}");
    assert!(stderr.contains("FAIL"), "No reason for refusal: {stderr}");
}

/// There is no artifact — the measurements were not recorded: a code of 0 would indicate an uncompleted task.
/// Mutants and tests don't catch anything — not the same.
#[test]
fn mutation_tasks_report_not_applicable() {
    let dir = sandbox();
    let out = run_with_stub(&["mutation-gateway"], &dir, &outcomes(5, 0, 0, 0, 5), 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    assert!(stderr.contains("N/A"), "N/A not named: {stderr}");
    assert!(!stderr.contains("PASS"), "N/A granted as PASS: {stderr}");
}

/// The flag should not reach the tool: task name is a literal in `match`,
/// the input. `argv` It doesn't go into the child process.
#[test]
fn mutation_tasks_do_not_forward_arguments() {
    let dir = sandbox();
    let args = ["mutation-task", "--exec=/bin/false"];
    // It checks the argv transmission, not the verdict: PASS is needed, so missed=0 doesn't save from failing at the threshold.
    let out = run_with_stub(&args, &dir, &outcomes(5, 4, 0, 1, 0), 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "Extra flag breaks the task: {stderr}");
    let argv = std::fs::read_to_string(dir.join("argv")).expect("The argv writes the stub.");
    let want = "mutants --package stellwerk-task --output target/mutants/stellwerk-task --jobs 2 --jobserver-tasks 8 --minimum-test-timeout 20";
    assert_eq!(argv.trim(), want, "Extra in child process: {argv}");
}

/// missed > 0 by itself does not block (ADR-0019): 4/5 = 80% higher than threshold 75, so
/// PASS, but the missed mutant remains in the evidence (`missed=1`).
#[test]
fn mutation_tasks_missed_gt_zero_does_not_block_when_threshold_ok() {
    let dir = sandbox();
    // caught=4, missed=1, timeout=0, unviable=0, total=5: 80% viable is caught.
    let out = run_with_stub(&["mutation-task"], &dir, &outcomes(5, 4, 1, 0, 0), 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "missed>0 should not block: {stderr}");
    assert!(stderr.contains("PASS"), "Verdict not named PASS: {stderr}");
    assert!(
        stderr.contains("missed=1"),
        "Evidence of missed lost: {stderr}"
    );
}

/// missed == 0 doesn't save from failing at the threshold: 74% Below 75 — FAIL, even though there are no skips.
#[test]
fn mutation_tasks_missed_zero_below_threshold_still_fails() {
    let dir = sandbox();
    // 74% Below the 75 threshold, missed==0 — it blocks exactly the percentage threshold.
    let out = run_with_stub(&["mutation-task"], &dir, &outcomes(100, 74, 0, 26, 0), 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(code_of(&out), 0, "Should block below 75: {stderr}");
    assert!(stderr.contains("FAIL"), "No reason for refusal: {stderr}");
}

/// missed == 0 and threshold passed — PASS.
#[test]
fn mutation_tasks_missed_zero_passes_when_threshold_ok() {
    let dir = sandbox();
    let out = run_with_stub(&["mutation-task"], &dir, &outcomes(5, 4, 0, 1, 0), 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    assert!(stderr.contains("PASS"), "The PASS is not named. {stderr}");
}

/// Data absence is not zero. If the missed data is absent, the measurement should be rejected.
#[test]
fn mutation_tasks_refuse_when_missed_missing() {
    let dir = sandbox();
    let artifact = r#"{"outcomes": [],
             "total_mutants": 5, "caught": 5, "timeout": 0, "unviable": 0, "success": 0,
             "cargo_mutants_version": "27.1.0"}"#;
    let out = run_with_stub(&["mutation-task"], &dir, artifact, 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(
        code_of(&out),
        0,
        "The missed task should be rejected: {stderr}"
    );
    assert!(stderr.contains("could not be parsed"), "{stderr}");
}

/// The API mutation gate must not mutate the whole CLI: the scope is closed in
/// xtask to the API sources, and only the API library and integration tests run against each mutant.
#[test]
fn mutation_api_scopes_the_cli_package_to_api_files() {
    let dir = sandbox();
    let out = run_with_stub(&["mutation-api"], &dir, &outcomes(5, 4, 0, 1, 0), 2);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    assert!(stderr.contains("stellwerk-cli-api"), "{stderr}");
    assert!(stderr.contains("PASS"), "{stderr}");
    let argv = std::fs::read_to_string(dir.join("argv")).expect("The argv writes the stub.");
    let want = "mutants --package stellwerk-cli --output target/mutants/stellwerk-cli-api --jobs 2 --jobserver-tasks 8 --minimum-test-timeout 20 --file crates/stellwerk-cli/src/api/** -- --lib --test api -- --test-threads=1";
    assert_eq!(argv.trim(), want, "Scoped mutation argv changed: {argv}");
}

/// A CI shard measures only its slice and leaves the verdict to the aggregate
/// step. The shard command must therefore succeed on a below-threshold slice:
/// failing the matrix job would deny the aggregate a complete measurement.
#[test]
fn mutation_shards_measure_and_defer_the_verdict() {
    let dir = sandbox();
    let out = run_with_stub_env(
        &["mutation-task"],
        &dir,
        &outcomes(4, 1, 3, 0, 0),
        1,
        &[("STELLWERK_MUTATION_SHARD", "2/8")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    assert!(stderr.contains("shard 2/8"), "{stderr}");
    assert!(stderr.contains("verdict deferred"), "{stderr}");
    assert!(
        !stderr.contains("PASS"),
        "a shard must not certify itself: {stderr}"
    );
    assert!(
        !stderr.contains("FAIL"),
        "a shard must not gate itself: {stderr}"
    );
    let argv = std::fs::read_to_string(dir.join("argv")).expect("The argv writes the stub.");
    let want = "mutants --package stellwerk-task --output target/mutants/stellwerk-task-shard-2 --jobs 2 --jobserver-tasks 8 --minimum-test-timeout 20 --shard 2/8 --sharding round-robin";
    assert_eq!(argv.trim(), want, "Sharded mutation argv changed: {argv}");
}

/// Gateway builds dominate its test time, so its shards keep contiguous slices
/// for incremental-build locality while task and API use round-robin balance.
#[test]
fn mutation_gateway_shards_preserve_slice_locality() {
    let dir = sandbox();
    let out = run_with_stub_env(
        &["mutation-gateway"],
        &dir,
        &outcomes(2, 2, 0, 0, 0),
        1,
        &[("STELLWERK_MUTATION_SHARD", "3/8")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    let argv = std::fs::read_to_string(dir.join("argv")).expect("The argv writes the stub.");
    let want = "mutants --package stellwerk-gateway --output target/mutants/stellwerk-gateway-shard-3 --jobs 2 --jobserver-tasks 8 --minimum-test-timeout 20 --shard 3/8 --sharding slice";
    assert_eq!(argv.trim(), want, "Sharded gateway argv changed: {argv}");
}

/// An invalid shard must be refused, never silently treated as an unsharded run.
#[test]
fn mutation_shards_refuse_an_invalid_environment_value() {
    let dir = sandbox();
    let out = run_with_stub_env(
        &["mutation-task"],
        &dir,
        &outcomes(4, 4, 0, 0, 0),
        2,
        &[("STELLWERK_MUTATION_SHARD", "8/8")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(code_of(&out), 0, "{stderr}");
    assert!(
        stderr.contains("invalid STELLWERK_MUTATION_SHARD"),
        "{stderr}"
    );
    assert!(
        !dir.join("argv").exists(),
        "invalid shard must not invoke cargo-mutants"
    );
}

fn write_shard_fixture(dir: &Path, label: &str, shard: usize, artifact: &str) {
    let path = dir.join(format!(
        "target/mutants/{label}-shard-{shard}/mutants.out/outcomes.json"
    ));
    std::fs::create_dir_all(path.parent().expect("fixture has a parent"))
        .expect("fixture directory is created");
    std::fs::write(path, artifact).expect("fixture is written");
}

/// The gate is on the sum of all shards, not on any one slice: every shard here
/// is below 75% except the combined measurement, which is 13/16 = 81.25%.
#[test]
fn mutation_aggregate_sums_shards_before_applying_the_threshold() {
    let dir = sandbox();
    for label in ["stellwerk-task", "stellwerk-gateway", "stellwerk-cli-api"] {
        for shard in 0..8 {
            let artifact = match shard {
                0 => outcomes(2, 0, 2, 0, 0),
                1 => outcomes(2, 1, 1, 0, 0),
                _ => outcomes(2, 2, 0, 0, 0),
            };
            write_shard_fixture(&dir, label, shard, &artifact);
        }
    }
    let out = run_with_stub(&["mutation-aggregate"], &dir, "", 1);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    for label in ["stellwerk-task", "stellwerk-gateway", "stellwerk-cli-api"] {
        assert!(
            stderr.contains(&format!("{label}: PASS — 81.25%")),
            "aggregate verdict for {label} missing: {stderr}"
        );
    }
}

/// The aggregated verdict still fails below 75%: 8/16 = 50% here.
#[test]
fn mutation_aggregate_fails_below_the_threshold() {
    let dir = sandbox();
    for label in ["stellwerk-task", "stellwerk-gateway", "stellwerk-cli-api"] {
        for shard in 0..8 {
            write_shard_fixture(&dir, label, shard, &outcomes(2, 1, 1, 0, 0));
        }
    }
    let out = run_with_stub(&["mutation-aggregate"], &dir, "", 1);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(code_of(&out), 0, "{stderr}");
    assert!(
        stderr.contains("stellwerk-task: FAIL — below the threshold 75% — 50.00%"),
        "{stderr}"
    );
}

/// A missing shard is absence of measurement, not a zero contribution.
#[test]
fn mutation_aggregate_refuses_a_missing_shard() {
    let dir = sandbox();
    for label in ["stellwerk-task", "stellwerk-gateway", "stellwerk-cli-api"] {
        for shard in 0..8 {
            if label == "stellwerk-gateway" && shard == 7 {
                continue;
            }
            write_shard_fixture(&dir, label, shard, &outcomes(2, 2, 0, 0, 0));
        }
    }
    let out = run_with_stub(&["mutation-aggregate"], &dir, "", 1);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(code_of(&out), 0, "{stderr}");
    assert!(stderr.contains("stellwerk-gateway"), "{stderr}");
    assert!(stderr.contains("shard 7"), "{stderr}");
    assert!(stderr.contains("no outcomes.json"), "{stderr}");
}

/// A clean runner has no `target/mutants`; the command creates it before calling cargo-mutants.
#[test]
fn mutation_creates_output_parent_on_clean_checkout() {
    use std::os::unix::fs::PermissionsExt;
    let dir = sandbox();
    let stub = dir.join("cargo-mutants");
    std::fs::write(&stub, STUB_STRICT_PARENT.replace("CODETAIL", "0"))
        .expect("The stub is written.");
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755))
        .expect("The stub is executable.");
    std::fs::write(dir.join("outcomes.json"), outcomes(1, 1, 0, 0, 0))
        .expect("The fixture is written.");
    let host = std::env::var("PATH").unwrap_or_default();
    let out = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .args(["mutation-task"])
        .current_dir(&dir)
        .env("PATH", format!("{}:{host}", dir.display()))
        .env("STUB_DIR", &dir)
        .env_remove("STELLWERK_MUTATION_SHARD")
        .output()
        .unwrap_or_else(|err| panic!("xtask could not be started: {err}"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(code_of(&out), 0, "{stderr}");
    assert!(dir
        .join("target/mutants/stellwerk-task/mutants.out/outcomes.json")
        .exists());
}

/// The workflow must run every scope and shard independently and gate on the aggregate.
#[test]
fn mutation_workflow_shards_and_aggregates() {
    let path = workspace_root().join(".github/workflows/mutation.yml");
    let yaml = std::fs::read_to_string(path).expect("mutation workflow is readable");
    for token in [
        "scope: [task, gateway, api]",
        "shard: [0, 1, 2, 3, 4, 5, 6, 7]",
        "STELLWERK_MUTATION_SHARD: ${{ matrix.shard }}/8",
        "uses: taiki-e/install-action@v2",
        "tool: cargo-mutants@27.1.0",
        "rustup toolchain install nightly-2026-10-01 --profile minimal --component rustfmt",
        "cargo xtask mutation-task",
        "cargo xtask mutation-gateway",
        "cargo xtask mutation-api",
        "target/mutants/${label}-shard-${MUTATION_SHARD_INDEX}/mutants.out/outcomes.json",
        "uses: actions/upload-artifact@v4",
        "if-no-files-found: error",
        "retention-days: 1",
        "uses: actions/download-artifact@v4",
        "merge-multiple: true",
        "cargo xtask mutation-aggregate",
    ] {
        assert!(
            yaml.contains(token),
            "mutation workflow misses `{token}`:\n{yaml}"
        );
    }
}
