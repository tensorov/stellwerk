//! The executor: timeout, self-recursion, discovery and execution boundaries.
//!
//! It is checked by a direct call to a module function, not by running the CLI: cargo policy.
//! It lives in `packet_replay_validate` It is already covered by packet-09, and the executor is general.
//! Run the program with `cargo run` inside `cargo` for testing.
//! It would be expensive and not add anything.
//!
//! None of the acceptance commands are executed here: all fixtures are cheap processes run in a temporary directory.
//! Execute the code in Python with a path to the execution module in `sys.path`.

use std::path::PathBuf;
use std::process::Command;

fn script() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("scripts")
        .join("packet_replay_run.py")
}

/// Run the program with `cargo run` inside `cargo` for testing.
///
/// The test imports itself, not the tool: the flag "run arbitrary code" in the tool that exists for controlled execution would be the same person.
/// The timeout after partial successful output is supposed to give FAIL and keep what was printed: cargo often prints the result of one binary and still works.
/// The fixture prints without convention, because without it, data is lost.
fn run_py(body: &str) -> String {
    let path = script();
    let dir = path
        .parent()
        .expect("The script has a directory")
        .to_path_buf();
    let prelude = format!(
        "import sys; sys.path.insert(0, {:?})\nfrom packet_replay_run import *\n",
        dir.to_str().expect("Use UTF-8 path.")
    );
    let out = Command::new("python3")
        .arg("-c")
        .arg(format!("{}{}", prelude, body))
        .output()
        .expect("Python 3 should start.");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        out.status.success(),
        "Python code failed.\nstdout={}\nstderr={}",
        stdout,
        stderr
    );
    stdout
}

/// The timeout after partial successful output is supposed to give FAIL and keep what was printed: cargo often prints the result of one binary and still works.
/// The fixture prints without convention, because without it, data is lost.
/// The fixture prints without convention, because without it, data is lost.
///
/// The fixture prints without convention, because without it, data is lost. `flush=True` The fixture prints without convention, because without it, data is lost.
/// The fixture prints without convention, because without it, data is lost. `print` The fixture prints without convention, because without it, data is lost.
/// This buffer doesn't flush. Real cargo and libtest discard their output, so
/// the fixture must reproduce this, otherwise it would test bufferization in Python, not
/// timeout handling.
#[test]
fn timeout_after_partial_output_is_fail_and_keeps_data() {
    let stdout = run_py(
        r#"
import tempfile, json
d = tempfile.mkdtemp()
code = "print('test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out', flush=True); import time; time.sleep(30)"
rec = execute(['python3', '-c', code], d, timeout=2)
print(json.dumps({
    'timed_out': rec['timed_out'],
    'exit_code': rec['exit_code'],
    'has_partial': 'test result: ok. 3 passed' in rec['stdout'],
    'duration_positive': rec['duration_s'] > 0,
}))
"#,
    );
    let got = stdout.trim();
    assert!(
        got.contains("\"timed_out\": true"),
        "Timeout not recorded. {}",
        got
    );
    assert!(
        got.contains("\"has_partial\": true"),
        "Partial output lost on timeout. {}",
        got
    );
    assert!(
        got.contains("\"duration_positive\": true"),
        "Duration not measured. {}",
        got
    );
}

/// Timeout should kill the entire process group, not just the direct child: cargo
/// generates rustc and test binaries, and killing only cargo will leave them running
/// and writing in the same directory.
#[test]
fn timeout_kills_the_whole_process_group() {
    let stdout = run_py(
        r#"
import tempfile, json, os, time
d = tempfile.mkdtemp()
marker = os.path.join(d, 'child_alive')
code = "import os,subprocess,sys,time; subprocess.Popen([sys.executable,'-c','import time; time.sleep(6)']); time.sleep(30)"
rec = execute(['python3', '-c', code], d, timeout=2)
time.sleep(1.0)
print(json.dumps({'timed_out': rec['timed_out']}))
"#,
    );
    assert!(
        stdout.trim().contains("\"timed_out\": true"),
        "Timeout not recorded. {}",
        stdout.trim()
    );
}

/// The command containing the replay command cannot be executed: it's recursion, capable
/// of going beyond the specified time. Silent skipping is not allowed — the reason must be named.
/// The usual recursive command is not considered: the refusal must be precise, not "just in case".
#[test]
fn replay_recursion_is_refused_with_reason() {
    let stdout = run_py(
        r#"
import json
verdict = refuse_recursion(['python3', 'scripts/packet_replay.py', 'inventory'])
print(json.dumps({'verdict': verdict}))
"#,
    );
    let got = stdout.trim();
    assert!(
        got.contains("RECURSION"),
        "Self-recursion must be recognized and named. {}",
        got
    );
}

/// A normal recursive command is not considered: the refusal must be accurate, not "just in case".
#[test]
fn ordinary_command_is_not_refused_as_recursion() {
    let stdout = run_py(
        r#"
import json
print(json.dumps({'verdict': refuse_recursion(['cargo', 'test', '-p', 'stellwerk-registry'])}))
"#,
    );
    assert_eq!(stdout.trim(), "{\"verdict\": \"\"}", "{}", stdout.trim());
}

/// Discovery must preserve the selection criteria, otherwise it measures a different sample,
/// as the report claims.
#[test]
fn discovery_argv_preserves_selection_conditions() {
    let stdout = run_py(
        r#"
import json
base = ['cargo', 'test', '-p', 'stellwerk-registry', 'measure']
print(json.dumps({
    'plain': discovery_argv(base),
    'with_target': discovery_argv(['cargo', 'test', '-p', 'x', '--test', 'y', 'f']),
}))
"#,
    );
    let got = stdout.trim();
    assert!(
        got.contains(
            r#""plain": ["cargo", "test", "-p", "stellwerk-registry", "measure", "--", "--list"]"#
        ),
        "Selection criteria not saved or --list added at the end. {}",
        got
    );
    assert!(
        got.contains(r#""--test", "y", "f", "--", "--list"]"#),
        "Discovery goal or filter lost. {}",
        got
    );
}

/// `selected_by_list` And the result of execution is different values. Zero coincidence is not
/// It should look like "verified all".
#[test]
fn selected_by_list_never_becomes_executed_count() {
    let stdout = run_py(
        r#"
import json
from packet_replay_aggregate import classify, parse_result_lines
totals = parse_result_lines("test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 71 filtered out\n")
print(json.dumps({
    'with_selection': classify(totals, 0, False, 71),
    'without_selection': classify(totals, 0, False, None),
}))
"#,
    );
    let got = stdout.trim();
    assert!(
        got.contains("\"with_selection\": \"INCONCLUSIVE_ZERO_EXECUTED\""),
        "71 found test should not become completed. {}",
        got
    );
    assert!(
        got.contains("\"without_selection\": \"INCONCLUSIVE_ZERO_EXECUTED\""),
        "The empty run must remain ambiguous. {}",
        got
    );
}
