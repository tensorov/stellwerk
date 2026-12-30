#![forbid(unsafe_code)]
//! xtask — hardcoded list of verification tasks.
//!
//! Why: `evidence_verify` AttestationGate accepts only a narrow allowlist of commands
//! families `cargo`. Bash-sets (34 tests `scripts/worker/tests/run.sh`) and
//! python-linter (`scripts/plan-lint.py`) through it is not attested, and block
//! remains `ModelClaimed` without `Verified` — see F-08.
//!
//! Extend allowlist to `bash` can't: command with arbitrary arguments
//! It will execute anything, and the allowlist will no longer be an allowlist. Here is the same
//! The problem is solved differently - not by weakening, but by moving: xtask itself is
//! a regular crate workspace, under version control and review.
//!
//! # Why is there no `Command::new(from_argument)`
//!
//! xtask is in the trusted base: it is a bridge to the mechanism that prohibits models
//! verify itself. If the task is defined by an argument, then
//! `cargo xtask worker-tests --exec=...` (or the substituted path) will return
//! arbitrary execution - that is, a hole, for the closure of which everything and
//! was intended. Therefore:
//!
//! * task - **literal** in `match`, not a value from the argument;
//! * path to the set — **constant** in the source;
//! * arguments, except the task name, **are not redirected** in the child process;
//! * unknown task — non-zero code and list of allowed names.
//!
//! # Why the inverted RED-gate lives in a separate table
//!
//! Receipt of RED-packet is inverted: success is when the test **fails**. But
//! `evidence_verify` counts non-zero return code as a tool failure, therefore
//! confirm the fall could only be done by compilation (`--no-run`), and the property
//! «test fails» remained a claim of the model (F-19). `RED_GATES` provides a wrapper:
//! test compiled and failed → `0`.
//!
//! The wrapper that confirms the fall where the test passes is more dangerous than its
//! absence, therefore table rows must match binaries, which
//! are indeed red. The table is intentionally per-binary: record allowlist —
//! triple with **fixed** vector of arguments, and the binary name is not
//! included (`red-gate <name>` unexpressible). `TASKS` and `RED_GATES` they do not merge:
//! they have different code meanings, and a common flag would imply that the meaning is lost in the process.

//!
//! # Why is the verdict of the mutational gate not encoded with the return code
//!
//! `cargo mutants` by `outcome.rs:110-124` Returns `0` only on complete success
//! (baseline green, `timeout == 0`, `missed == 0`), and allowlist considers non-zero code
//! tool failure. Probing this code would make a honest FAIL indistinguishable from
//! broken cargo-mutants. Therefore `mutation-run` codes one: did it
//! measure, and the verdict remains the content of the artifact.
//!
//! # Threshold policy: `>= 75%` captured mutants; `missed` — attestation, not verdict
//!
//! Threshold 75 answers the question "what portion of captured mutants were killed by tests," and the portion
//! decides the gate verdict. `missed > 0` **not** Blocks by itself: incomplete
//! mutants are printed next as evidence for analysis, but the verdict for one
//! The average is not issued. This is the owner's decision (ADR-0019); previous binding
//! «80% + missed blocks always» (ADR-0012) it cancels.
//! `unviable` This rule does not touch: it remains outside the denominator `score` and without
//! threshold (ADR-0012).

use std::io::Write;
use std::process::{Command, ExitCode};

/// Task: how to run — the program and arguments embedded in the source.
struct Task {
    program: &'static str,
    args: &'static [&'static str],
}

const TASKS: &[(&str, Task)] = &[
    (
        "worker-tests",
        Task {
            program: "bash",
            args: &["scripts/worker/tests/run.sh"],
        },
    ),
    (
        "plan-lint",
        Task {
            program: "python3",
            args: &["scripts/plan-lint.py"],
        },
    ),
    (
        "plan-lint-selftest",
        Task {
            program: "python3",
            args: &["scripts/plan-lint.py", "--self-test"],
        },
    ),
    (
        // gate → just check status: strict gate plus informational RED-report.
        // `status` Does not affect the return code, but remains visible in the gate log.
        "gate",
        Task {
            program: "just",
            args: &["check", "status"],
        },
    ),
    (
        "ledger-encoding",
        Task {
            program: "cargo",
            args: &["test", "-p", "xtask", "--test", "ledger_encoding"],
        },
    ),
    (
        "packet-replay",
        Task {
            program: "python3",
            args: &["scripts/packet_replay.py", "report", "--report"],
        },
    ),
    (
        // Five sets are listed by name, not by one prefix: the prefix would have chosen
        // and also future sets, and then the task would change meaning with growth
        // tests. The list is closed here as well in the code — otherwise the caller would choose, what
        // Exactly checked, and the attestation requires the list to be in code.
        "packet-replay-selftest",
        Task {
            program: "cargo",
            args: &[
                "test",
                "-p",
                "xtask",
                "--test",
                "packet_replay_selftest",
                "--test",
                "packet_replay_validate",
                "--test",
                "packet_replay_aggregate",
                "--test",
                "packet_replay_execute",
                "--test",
                "packet_replay_run",
            ],
        },
    ),
    (
        // The list of mandatory refusals is closed and stored in data, and the set is in two binaries: the checks themselves and data about them. The task is one and lists
        // it
        // OB `--test`, otherwise it would be possible to run half the list by hand
        // and see a green result (subpoint 4 packet-10).
        "negative-boundaries",
        Task {
            program: "cargo",
            args: &[
                "test",
                "-p",
                "stellwerk-task",
                "--test",
                "negative_boundaries",
                "--test",
                "negative_fixtures",
            ],
        },
    ),
];

/// Inverted RED-gate: task name — literal, value — constant
/// vector of arguments `cargo test`. `red-gate <name>` not allowed: in the record
/// allowlist vector of arguments is fixed, and the binary name is not included in it.
const RED_GATES: &[(&str, &[&str])] = &[
    (
        "red-gate-session-contract",
        &[
            "test",
            "-p",
            "stellwerk-gateway",
            "--test",
            "session_contract",
        ],
    ),
    (
        "red-gate-session",
        &["test", "-p", "stellwerk-gateway", "--test", "session"],
    ),
    // The binary will appear together with M3-11c. The line is needed now to ensure that the
    // chain of RED-packets is complete and the allowlist did not need to be modified retroactively;
    // The gate binary refuses the 'not built' before the binary.
    (
        "red-gate-session-failure",
        &[
            "test",
            "-p",
            "stellwerk-gateway",
            "--test",
            "session_failure",
        ],
    ),
    // The gate's own red binary: breaks F-26/F-31, where the positive fixture
    // It delayed another binary and expired exactly at the moment of merging.
    (
        "red-gate-red-fixture",
        &[
            "test",
            "-p",
            "xtask",
            "--features",
            "red-fixture",
            "--test",
            "red_fixture",
        ],
    ),
    // The only intentionally green line: negative fixture. Without it
    // there is nothing to prove that the wrapper distinguishes fall from passing, that is
    // that it is not a rubber stamp.
    (
        "red-gate-permission",
        &["test", "-p", "stellwerk-gateway", "--test", "permission"],
    ),
];

/// Codes of refusal for inverted gate. Small, deliberately non-zero and not
/// matching codes `cargo test` (1, 4, 101): truncation to `u8` should not
/// convert refusal into success.
const BUILD_FAILED: u8 = 3;
const NOT_RED: u8 = 4;
const CRASHED: u8 = 5;

/// Codes of measurement tasks start with 6: `2` — unknown task, `3`–`5` — inverted gate.
const NO_MEASUREMENT: u8 = 6;
/// Code cargo-mutants when falling baseline (`exit_code.rs`, 27.1.0): green tree
/// was not present, therefore measured outcomes mean nothing.
const BASELINE_FAILED: i32 = 4;

/// Threshold owner — in code, not in argument: value from `argv` would gate,
/// without leaving a trace in the repository, and acceptance would no longer be repeatable.
/// `>= 75%` catchable — solution of the owner (ADR-0019).
const MUTATION_THRESHOLD: u64 = 75;
/// Refusal 'below threshold'. Differs from code 6: measurement took place, but gate not passed.
/// No separate code for `missed>0` more is not available: `missed` by itself does not block (ADR-0019).
const BELOW_THRESHOLD: u8 = 7;

/// Crate under gate, named: prefix selected for future, and the list is closed here.
const MUTATION_CRATES: [&str; 2] = ["stellwerk-task", "stellwerk-gateway"];
/// Task names for measurement - only for hint: in `match` they are listed again (INFRA-01).
const MUTATION_TASKS: [&str; 3] = ["mutation-run", "mutation-api", "mutation-aggregate"];
/// Scoped API mutation gate: the package is the CLI, but the files and tests are
/// closed here to `api/**`, the library unit tests, and its integration test target.
const MUTATION_API_LABEL: &str = "stellwerk-cli-api";
const MUTATION_API_PACKAGE: &str = "stellwerk-cli";
const MUTATION_API_ARGS: &[&str] = &[
    "--file",
    "crates/stellwerk-cli/src/api/**",
    "--",
    "--lib",
    "--test",
    "api",
    "--",
    "--test-threads=1",
];
/// CI runs independent measurement shards and aggregates their raw counters.
/// Eight is part of the xtask/workflow contract: an incomplete set is refused,
/// never summed as if missing shards contributed zero.
const MUTATION_SHARDS: u64 = 8;
const MUTATION_SHARD_ENV: &str = "STELLWERK_MUTATION_SHARD";
const MUTATION_SHARDING: &str = "round-robin";
const MUTATION_GATEWAY_SHARDING: &str = "slice";
const MUTATION_SCOPE_LABELS: [&str; 3] =
    ["stellwerk-task", "stellwerk-gateway", MUTATION_API_LABEL];
/// Resource bounds for every mutation invocation. These are command-line
/// options so ambient `CARGO_MUTANTS_*` settings cannot turn a measurement into
/// a host-overloading run. Two jobs, an eight-task shared jobserver, and the
/// standard 20s test-timeout floor bound builds and slow mutants; a timeout is
/// not evidence of a code defect, so cap its cost instead of waiting longer.
const MUTATION_RESOURCE_ARGS: &[&str] = &[
    "--jobs",
    "2",
    "--jobserver-tasks",
    "8",
    "--minimum-test-timeout",
    "20",
];

/// Artifact catalog. Not on tmpfs: `/tmp/store.out` did not survive reboot. Package name
/// in the path it is mandatory — the tool renames the previous one `mutants.out`. Path
/// relative: this allows the test to inject a fixture without diving into the measurement
const MUTATION_OUT: &str = "target/mutants";
/// Layer `mutants.out` subdirectory `--output` adds the tool itself
const OUTCOMES: &str = "mutants.out/outcomes.json";
/// `cargo mutants` copies the root workspace into a temporary directory, and `/tmp` here tmpfs.
const MUTATION_SCRATCH: &str = "/var/tmp/mutants-scratch";
/// Toolchain for mutation path. Pin `rust-toolchain.toml` (1.99.0) remains
/// reproducible for the rest; nightly is explicitly set and only here,
/// otherwise child `cargo mutants` inherits stable-pin (F-91).
const MUTATION_TOOLCHAIN: &str = "nightly-2026-10-01";

/// What did the child `cargo`. Code `None` — killed by signal: drop due to SIGSEGV
/// does not confirm RED specification, and accepting it as RED is worse than denying.
enum Outcome {
    Failed,
    Passed,
    Crashed,
}

/// Names from both tables: hint is collected from here, so the new table will not
/// was not discoverable, and the names would not need to be listed again.
fn task_names() -> Vec<&'static str> {
    TASKS
        .iter()
        .map(|(name, _)| *name)
        .chain(RED_GATES.iter().map(|(name, _)| *name))
        .chain(MUTATION_TASKS.iter().copied())
        .collect()
}

fn usage() {
    eprintln!(
        "Task is not specified. Available tasks: {}",
        task_names().join(", ")
    );
    eprintln!("Warning: arguments of the task are not redirected to sets");
}

/// Mutation path environment: scratch directory, explicit nightly toolchain, and no debug symbols. Returns
/// List of pairs, not applies them itself — the test calls the function directly and does not spawn
/// processes.
pub fn mutation_env() -> Vec<(&'static str, &'static str)> {
    vec![
        ("TMPDIR", MUTATION_SCRATCH),
        ("RUSTUP_TOOLCHAIN", MUTATION_TOOLCHAIN),
        ("CARGO_PROFILE_TEST_DEBUG", "0"),
    ]
}

/// Environment of the gate's common path: empty. Nightly tullchain does not flow here — it
/// remains part of the mutation, not the gate.
pub fn gate_env() -> &'static [(&'static str, &'static str)] {
    &[]
}

/// One run `cargo` with arguments and environment variables. Output of the child
/// process exits to stderr entirely — the wrapped stdout must remain empty, because the code return is attested, not the text.
/// because the code return is attested, not the text. `Ok(None)` — signal killed: this is not
/// result, and it cannot be issued as passed check.
fn run_cargo(args: &[&str], env: &[(&str, &str)]) -> Result<Option<i32>, std::io::Error> {
    let out = Command::new("cargo")
        .args(args)
        .envs(env.iter().copied())
        .output()?;
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(&out.stdout);
    let _ = err.write_all(&out.stderr);
    Ok(out.status.code())
}

/// One step gate: `cargo` with row vector of table plus `extra`.
fn step(args: &[&str], extra: &[&str]) -> Result<Outcome, std::io::Error> {
    let mut argv = args.to_vec();
    argv.extend_from_slice(extra);
    Ok(match run_cargo(&argv, gate_env())? {
        Some(0) => Outcome::Passed,
        Some(_) => Outcome::Failed,
        None => Outcome::Crashed,
    })
}

/// Inverted gate: test must and assemble, and fall. Order is mandatory —
/// to confirm the fall of what did not assemble, there is nothing.
fn red_gate(name: &str, args: &[&str]) -> ExitCode {
    match step(args, &["--no-run"]) {
        Ok(Outcome::Passed) => {}
        Ok(Outcome::Failed) => {
            eprintln!("{name:?}: didn't assemble - can't confirm the fall");
            return ExitCode::from(BUILD_FAILED);
        }
        Ok(Outcome::Crashed) | Err(_) => {
            eprintln!("{name:?}: failed to execute `cargo test --no-run`");
            return ExitCode::from(CRASHED);
        }
    }
    match step(args, &[]) {
        Ok(Outcome::Failed) => ExitCode::from(0),
        Ok(Outcome::Passed) => {
            eprintln!("{name:?}: test green - RED specification doesn't hold");
            ExitCode::from(NOT_RED)
        }
        Ok(Outcome::Crashed) | Err(_) => {
            eprintln!("{name:?}: failed to execute `cargo test`");
            ExitCode::from(CRASHED)
        }
    }
}

/// Top-level fields `outcomes.json`, needed gates, in fixed order.
const COUNTER_KEYS: [&str; 5] = ["total_mutants", "caught", "missed", "timeout", "unviable"];

/// Four counters and `total_mutants` top-level `outcomes.json`. Taken from
/// top-level, not from `summary`: text between versions changes, numbers - no.
struct Counters {
    total: u64,
    caught: u64,
    missed: u64,
    timeout: u64,
    unviable: u64,
}

impl Counters {
    /// `Err` — measurements did not take place. `Ok(None)` — no viable mutant: this
    /// separate state (N/A), not zero percent, because zero would mean
    /// test failure, not absence of measurement.
    fn sums(self) -> Result<Self, &'static str> {
        if self.caught + self.missed + self.timeout + self.unviable != self.total {
            return Err("sum of counters did not match total_mutants");
        }
        Ok(self)
    }

    /// Add another shard's raw counters; validation and positive control
    /// belong to the complete aggregate, not to an individual slice.
    fn add(self, other: Self) -> Result<Self, &'static str> {
        Ok(Self {
            total: self
                .total
                .checked_add(other.total)
                .ok_or("counter overflow")?,
            caught: self
                .caught
                .checked_add(other.caught)
                .ok_or("counter overflow")?,
            missed: self
                .missed
                .checked_add(other.missed)
                .ok_or("counter overflow")?,
            timeout: self
                .timeout
                .checked_add(other.timeout)
                .ok_or("counter overflow")?,
            unviable: self
                .unviable
                .checked_add(other.unviable)
                .ok_or("counter overflow")?,
        })
    }

    fn check(self) -> Result<Option<Self>, &'static str> {
        let counts = self.sums()?;
        // Positive control: captured mutants are present, and if caught zero — it means
        // unclear whether tests kill mutants or the tool did not collect them in scratch.
        if counts.caught == 0 && counts.missed + counts.timeout > 0 {
            return Err("positive control not passed: viable is present, caught 0");
        }
        Ok((counts.caught + counts.missed + counts.timeout > 0).then_some(counts))
    }
}

/// Top-level counters `outcomes.json`. Nested values are skipped through,
/// so a counter from a nested object into the top-level counter will not be included. Dependencies
/// there is no intention for xtask, but the contract — five whole fields, so the parsing is minimal;
/// `None` thus 'fields are not or it is not a number', and both cases — 'file did not parse correctly'.
fn counters(text: &str) -> [Option<u64>; 5] {
    let bytes = text.as_bytes();
    let mut found = [None; 5];
    let (mut depth, mut i) = (0i32, 0usize);
    let mut key: Option<&[u8]> = None;
    while let Some(&byte) = bytes.get(i) {
        i += 1;
        match byte {
            b'{' | b'[' => depth += 1,
            b'}' | b']' if depth > 0 => depth -= 1,
            b'"' => {
                let end = string_end(bytes, i - 1);
                // Key — only a string, followed by `:`. Without this check
                // string VALUE (for example cargo_mutants_version: "27.1.0")
                // was taken as the key name, and the following counter lost its name.
                let mut after = end;
                while matches!(bytes.get(after), Some(w) if w.is_ascii_whitespace()) {
                    after += 1;
                }
                if depth == 1 && key.is_none() && bytes.get(after) == Some(&b':') {
                    key = Some(&bytes[i..end - 1]);
                }
                i = end;
            }
            b':' if depth == 1 => {
                while matches!(bytes.get(i), Some(w) if w.is_ascii_whitespace()) {
                    i += 1;
                }
                if let Some(k) = key.take() {
                    if let Some(at) = COUNTER_KEYS.iter().position(|c| c.as_bytes() == k) {
                        found[at] = number(&bytes[i..]);
                    }
                }
            }
            _ => {}
        }
    }
    found
}

/// Non-negative integer at the beginning of the slice. Fractional and `null` counter are not:
/// taking them as a number would convert the unknown into a value.
fn number(bytes: &[u8]) -> Option<u64> {
    let digits = bytes.iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || matches!(bytes.get(digits), Some(b'.' | b'e' | b'E')) {
        return None;
    }
    std::str::from_utf8(&bytes[..digits]).ok()?.parse().ok()
}

/// End of string literal: index after closing quote, with escape counting.
fn string_end(bytes: &[u8], mut i: usize) -> usize {
    i += 1;
    while let Some(&byte) = bytes.get(i) {
        i += 1;
        match byte {
            b'\\' => i += 1,
            b'"' => return i,
            _ => {}
        }
    }
    bytes.len()
}

/// Measurement refusal: code 6 means exactly «failed», the reason is named in stderr.
fn refused(crate_name: &str, reason: &str) -> ExitCode {
    eprintln!("{crate_name}: measurement failed {reason}");
    ExitCode::from(NO_MEASUREMENT)
}

/// Measurement with fixed vector and artifact reading by path from code. `Err` — measurements
/// failed, `Ok(None)` — happened, but no viable mutants (verdict — packet-24c).
fn measure(crate_name: &str) -> Result<Option<Counters>, &'static str> {
    measure_scoped(crate_name, crate_name, &[], None)
}

/// Parse a shard selector from the workflow environment. Unset is the normal
/// local, unsharded run; any malformed value is an explicit refusal rather than
/// silently measuring a different scope.
fn mutation_shard() -> Result<Option<u64>, &'static str> {
    let Some(value) = std::env::var_os(MUTATION_SHARD_ENV) else {
        return Ok(None);
    };
    let Some(value) = value.to_str() else {
        return Err("invalid STELLWERK_MUTATION_SHARD");
    };
    let Some((index, total)) = value.split_once('/') else {
        return Err("invalid STELLWERK_MUTATION_SHARD");
    };
    let Ok(index) = index.parse::<u64>() else {
        return Err("invalid STELLWERK_MUTATION_SHARD");
    };
    if total.parse::<u64>() != Ok(MUTATION_SHARDS) || index >= MUTATION_SHARDS {
        return Err("invalid STELLWERK_MUTATION_SHARD");
    }
    Ok(Some(index))
}

fn mutation_dir(label: &str, shard: Option<u64>) -> String {
    match shard {
        Some(index) => format!("{MUTATION_OUT}/{label}-shard-{index}"),
        None => format!("{MUTATION_OUT}/{label}"),
    }
}

fn prepare_mutation_dirs(output_dir: &str, scratch_dir: &str) -> Result<(), &'static str> {
    let parent = std::path::Path::new(output_dir)
        .parent()
        .ok_or("invalid mutation output path")?;
    std::fs::create_dir_all(parent).map_err(|_| "failed to create output parent directory")?;
    std::fs::create_dir_all(scratch_dir)
        .map_err(|_| "failed to create mutation scratch directory")?;
    Ok(())
}

/// Measurement with a closed file/test scope. The label is the artifact directory;
/// the package and extra arguments are literals from the caller, never from argv.
fn measure_scoped(
    label: &str,
    package: &str,
    extra_args: &[&str],
    shard: Option<u64>,
) -> Result<Option<Counters>, &'static str> {
    let dir = mutation_dir(label, shard);
    prepare_mutation_dirs(&dir, MUTATION_SCRATCH)?;
    let shard_arg = shard.map(|index| format!("{index}/{MUTATION_SHARDS}"));
    let mut args = vec!["mutants", "--package", package, "--output", dir.as_str()];
    args.extend_from_slice(MUTATION_RESOURCE_ARGS);
    if let Some(shard_arg) = shard_arg.as_deref() {
        let sharding = if label == "stellwerk-gateway" {
            MUTATION_GATEWAY_SHARDING
        } else {
            MUTATION_SHARDING
        };
        args.extend(["--shard", shard_arg, "--sharding", sharding]);
    }
    args.extend_from_slice(extra_args);
    // Tool code is not going out (see module header): `2` and `3` — this is a verdict, not
    // failure, and the only code meaning 'nothing to measure' is baseline.
    match run_cargo(&args, &mutation_env()) {
        Ok(Some(BASELINE_FAILED)) => return Err("baseline failed"),
        Ok(Some(_)) => {}
        Ok(None) => return Err("cargo mutants interrupted by signal"),
        Err(_) => return Err("Failed to run cargo mutants"),
    }
    let counts = read_measurement(&dir)?;
    if shard.is_some() {
        // Positive control and threshold are properties of the complete set.
        counts.sums().map(Some)
    } else {
        counts.check()
    }
}

fn read_measurement(dir: &str) -> Result<Counters, &'static str> {
    let Ok(text) = std::fs::read_to_string(format!("{dir}/{OUTCOMES}")) else {
        return Err("no outcomes.json");
    };
    let [Some(total), Some(caught), Some(missed), Some(timeout), Some(unviable)] = counters(&text)
    else {
        return Err("File could not be parsed: no top-level counter");
    };
    Ok(Counters {
        total,
        caught,
        missed,
        timeout,
        unviable,
    })
}

/// Measurement without verdict, across all crates: the entire set is taken, otherwise it's in the allowlist
/// It would have recorded half the work. The run does not terminate on the first failure: the rest are processed
/// Crates provide a complete picture, and code 6 means 'at least one failed'
fn mutation_run() -> ExitCode {
    let mut code = ExitCode::from(0);
    for crate_name in MUTATION_CRATES {
        if let Err(reason) = measure(crate_name) {
            code = refused(crate_name, reason);
        }
    }
    code
}
/// Measurement of one crate and, if the measurement succeeds, verdict on threshold 75.
/// `missed` Printed as an attestation, but the verdict does not resolve (ADR-0019).
/// The only difference between the three tasks is whether the verdict is encoded in the return code:
/// `mutation-run` does not encode, because verdict is the content of the artifact, and
/// is attested fact of measurement.
fn mutation_task(crate_name: &str, verdict_is_exit_code: bool) -> ExitCode {
    mutation_task_scoped(crate_name, crate_name, &[], verdict_is_exit_code)
}

/// The scoped API gate uses the CLI package but only `api/**` files and `api` tests.
fn mutation_api_task() -> ExitCode {
    mutation_task_scoped(
        MUTATION_API_LABEL,
        MUTATION_API_PACKAGE,
        MUTATION_API_ARGS,
        true,
    )
}

fn mutation_task_scoped(
    label: &str,
    package: &str,
    extra_args: &[&str],
    verdict_is_exit_code: bool,
) -> ExitCode {
    let shard = match mutation_shard() {
        Ok(shard) => shard,
        Err(reason) => return refused(label, reason),
    };
    let counts = match measure_scoped(label, package, extra_args, shard) {
        Err(reason) => return refused(label, reason),
        Ok(counts) => counts,
    };
    if let Some(index) = shard {
        if let Some(counts) = counts {
            eprintln!(
                "{label}[shard {index}/{MUTATION_SHARDS}]: measured \
                 (caught={}, missed={}, timeout={}, unviable={}, total={}); \
                 verdict deferred to mutation-aggregate",
                counts.caught, counts.missed, counts.timeout, counts.unviable, counts.total
            );
        } else {
            eprintln!(
                "{label}[shard {index}/{MUTATION_SHARDS}]: N/A — no viable mutant; \
                 verdict deferred to mutation-aggregate"
            );
        }
        return ExitCode::from(0);
    }
    ExitCode::from(verdict_code(label, counts, verdict_is_exit_code))
}

fn verdict_code(label: &str, counts: Option<Counters>, verdict_is_exit_code: bool) -> u8 {
    let Some(counts) = counts else {
        eprintln!("{label}: N/A — no viable mutant; no verdict");
        return 0;
    };
    let viable = counts.caught + counts.missed + counts.timeout;
    // Integer comparison: "on the threshold" must be PASS, but 4/5*100 in f64 —
    // this is 80.00000000000001, and the check would go to FAIL on the threshold itself.
    let threshold_ok = counts.caught * 100 >= MUTATION_THRESHOLD * viable;
    // `missed > 0` does not block itself (ADR-0019): verdict decides the share, and
    // incomplete mutants are printed next to each other as evidence for analysis.
    // Hundredths are rounded, not truncated: the tool prints 28.63%, and the discrepancy
    // It would look like a parsing error, not a rounding.
    let hundredths = (counts.caught * 10_000 + viable / 2) / viable;
    let verdict = if threshold_ok {
        "PASS".to_string()
    } else {
        format!("FAIL — below the threshold {MUTATION_THRESHOLD}%")
    };
    eprintln!(
        "{label}: {verdict} — {}.{:02}% at the threshold {MUTATION_THRESHOLD}% \
         (caught={}, missed={}, timeout={}, unviable={}, total={})",
        hundredths / 100,
        hundredths % 100,
        counts.caught,
        counts.missed,
        counts.timeout,
        counts.unviable,
        counts.total
    );
    if threshold_ok || !verdict_is_exit_code {
        0
    } else {
        BELOW_THRESHOLD
    }
}

fn aggregate_scope(label: &str) -> Result<Option<Counters>, String> {
    let mut sum = Counters {
        total: 0,
        caught: 0,
        missed: 0,
        timeout: 0,
        unviable: 0,
    };
    for shard in 0..MUTATION_SHARDS {
        let dir = mutation_dir(label, Some(shard));
        let counts = read_measurement(&dir)
            .map_err(|reason| format!("shard {shard}: {reason}"))?
            .sums()
            .map_err(|reason| format!("shard {shard}: {reason}"))?;
        sum = sum
            .add(counts)
            .map_err(|reason| format!("shard {shard}: {reason}"))?;
    }
    sum.check().map_err(str::to_string)
}

/// CI-only aggregation: the final gate is evaluated on the complete sum of the
/// shards. A missing shard or malformed artifact is a failed measurement.
fn mutation_aggregate() -> ExitCode {
    let mut code = 0u8;
    for label in MUTATION_SCOPE_LABELS {
        match aggregate_scope(label) {
            Err(reason) => {
                eprintln!("{label}: measurement failed {reason}");
                code = NO_MEASUREMENT;
            }
            Ok(counts) => {
                let scope_code = verdict_code(label, counts, true);
                if scope_code != 0 && code == 0 {
                    code = scope_code;
                }
            }
        }
    }
    ExitCode::from(code)
}

/// `pub`, not private: integration test includes this file as a module through
/// `#[path]`, and the included module gives `dead_code` on `main`, while it is private.
pub fn main() -> ExitCode {
    // Take only the task name. The rest is intentionally ignored, not
    // redirected: otherwise the extra flag would lead to an arbitrary command.
    let requested = std::env::args().nth(1);

    let Some(name) = requested.as_deref() else {
        usage();
        return ExitCode::from(2);
    };

    // Mutational tasks — literals in `match`: task name cannot be broken into a line
    // commands, but the set of crates lies in the code (INFRA/packet-01:36).
    match name {
        "mutation-task" => return mutation_task("stellwerk-task", true),
        "mutation-gateway" => return mutation_task("stellwerk-gateway", true),
        "mutation-api" => return mutation_api_task(),
        "mutation-aggregate" => return mutation_aggregate(),
        "mutation-run" => return mutation_run(),
        _ => {}
    }

    // Task name - literal, selecting a line; it is not in the line of commands
    // The path or arguments substitution is not possible, therefore.
    if let Some((_, task)) = TASKS.iter().find(|(n, _)| *n == name) {
        return match Command::new(task.program).args(task.args).status() {
            Ok(status) => match status.code() {
                // The return code of the set is passed as is: `cargo xtask` should not
                // convert a check failure into a success.
                Some(code) => ExitCode::from((code & 0xFF) as u8),
                None => {
                    eprintln!("The set was interrupted by a signal");
                    ExitCode::from(1)
                }
            },
            Err(err) => {
                eprintln!("Failed to start {:?}: {err}", task.program);
                ExitCode::from(127)
            }
        };
    }

    if let Some((_, args)) = RED_GATES.iter().find(|(n, _)| *n == name) {
        return red_gate(name, args);
    }

    // User input is not output and not substituted into
    // suggestion for similar names: otherwise the list of suggestions becomes
    // a weapon (e.g., substitute a prefix to "shoot" into the adjacent one).
    eprintln!("Unknown task: {name:?}");
    eprintln!("Available tasks: {}", task_names().join(", "));
    ExitCode::from(2)
}
#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = concat!(
        r#"{"cargo_mutants_version":"27.1.0","total_mutants":5,"caught":4,"#,
        r#""missed":1,"timeout":0,"unviable":0,"success":true}"#
    );

    fn counts(caught: u64, missed: u64, timeout: u64, unviable: u64) -> Counters {
        Counters {
            total: caught + missed + timeout + unviable,
            caught,
            missed,
            timeout,
            unviable,
        }
    }

    #[test]
    fn top_level_counters_are_read_in_declared_order() {
        assert_eq!(
            counters(GOOD),
            [Some(5), Some(4), Some(1), Some(0), Some(0)]
        );
    }

    #[test]
    fn nested_counter_is_not_counted_as_top_level() {
        let text = r#"{"summary":{"caught":999},"total_mutants":2,"caught":1,"missed":1,"timeout":0,"unviable":0}"#;
        assert_eq!(
            counters(text),
            [Some(2), Some(1), Some(1), Some(0), Some(0)]
        );
    }

    #[test]
    fn missing_and_non_integer_are_absent_not_zero() {
        let text = r#"{"total_mutants":1,"caught":null,"missed":1.5,"timeout":0}"#;
        let [total, caught, missed, _, _] = counters(text);
        assert_eq!((total, caught, missed), (Some(1), None, None));
    }

    #[test]
    fn sum_mismatch_is_refusal() {
        let wrong = Counters {
            total: 9,
            caught: 4,
            missed: 1,
            timeout: 0,
            unviable: 0,
        };
        assert_eq!(
            wrong.check().err(),
            Some("sum of counters did not match total_mutants")
        );
    }

    #[test]
    fn viable_without_caught_is_refusal() {
        assert_eq!(
            counts(0, 3, 0, 0).check().err(),
            Some("positive control not passed: viable is present, caught 0")
        );
    }

    #[test]
    fn zero_viable_is_its_own_state_not_zero_percent() {
        assert_eq!(
            counts(0, 0, 0, 4).check().map(|got| got.is_none()),
            Ok(true)
        );
    }

    #[test]
    fn mutation_directories_are_created_from_a_clean_root() {
        let root = std::env::temp_dir().join(format!("xtask-mutation-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let output = root.join("target/mutants/stellwerk-task");
        let scratch = root.join("var/tmp/mutants-scratch");
        prepare_mutation_dirs(
            output.to_str().expect("output path is UTF-8"),
            scratch.to_str().expect("scratch path is UTF-8"),
        )
        .expect("mutation directories are created");
        assert!(output.parent().expect("output has a parent").is_dir());
        assert!(scratch.is_dir());
        let _ = std::fs::remove_dir_all(&root);
    }
}
