//! Arithmetic run check: summation of lines. `test result` Final classification.
//!
//! The process is checked for execution: the Python module is run exactly as it would be by packet-10.
//! No acceptance commands are executed.
//! The tool only parses the string and prints the verdict.

use std::path::PathBuf;
use std::process::Command;

/// `xtask` It lies at the root of the repository, not in `crates/`the directory.
/// Therefore, it should be moved up to the next level. `parent` This extra step would exceed the workspace boundaries.
/// Classify the string: find `CLASS=StringClassification` in the output aggregator.
/// `xtask` It lies at the root of the repository, not in `crates/`the directory.
/// Therefore, it should be moved up to the next level. `parent` This extra step would exceed the workspace boundaries.
/// Classify the string: find `CLASS=StringClassification` in the output aggregator.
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

fn agg(input: &str, exit_code: i32) -> String {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("python3")
        .arg(script())
        .args(["aggregate", "--exit-code", &exit_code.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("aggregator must spawn");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write fixture");
    let out = child.wait_with_output().expect("aggregator must finish");
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn class_of(stdout: &str) -> String {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("CLASS="))
        .unwrap_or("no CLASS")
        .trim()
        .to_owned()
}

fn field_of(stdout: &str, key: &str) -> String {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{key}=")))
        .unwrap_or("no")
        .trim()
        .to_owned()
}

/// The position filter `measure` is not becoming the target.
/// One line FAILED among several ok → FAIL.
///
/// Branch `failed > 0` not covered by any test: green lines summed up
/// correctly, but the failure was silently passed as PASS.
#[test]
fn one_failed_line_among_ok_is_fail() {
    let fixture = "\
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out";
    let out = agg(fixture, 0);
    assert_eq!(field_of(&out, "FAILED"), "1", "{}", out);
    assert_eq!(
        class_of(&out),
        "FAIL",
        "one dropped line invalidates the entire run: {}",
        out
    );
}

#[test]
fn several_result_lines_are_summed() {
    let fixture = "\
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 3 filtered out
test result: ok. 10 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
    let out = agg(fixture, 0);
    assert_eq!(field_of(&out, "RESULT_LINES"), "3", "three lines: {}", out);
    assert_eq!(field_of(&out, "PASSED"), "22", "5+7+10=22: {}", out);
    assert_eq!(field_of(&out, "FILTERED"), "3", "0+3+0: {}", out);
}

/// f. First line 0/49, second line 22 → PASS with passed_total=22.
///    This is the exact scenario where taking the first line would yield a false zero.
/// f. First line 0/49, second line 22 → PASS with passed_total=22.
///    This is the exact scenario where taking the first line would yield a false zero.
#[test]
fn zero_then_passed_sums_to_pass() {
    let fixture = "\
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 49 filtered out
test result: ok. 22 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out";
    let out = agg(fixture, 0);
    assert_eq!(
        field_of(&out, "PASSED"),
        "22",
        "taken sum, not first: {}",
        out
    );
    assert_eq!(
        class_of(&out),
        "PASS",
        "filtered does not make the result weak: {}",
        out
    );
}

/// g. Only 0 passed / 49 filtered → INCONCLUSIVE_ZERO_EXECUTED.
/// g. Only 0 passed / 49 filtered → INCONCLUSIVE_ZERO_EXECUTED.
#[test]
fn zero_passed_with_filtered_is_inconclusive() {
    let fixture = "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 49 filtered out";
    let out = agg(fixture, 0);
    assert_eq!(class_of(&out), "INCONCLUSIVE_ZERO_EXECUTED", "{}", out);
    assert_eq!(field_of(&out, "PASSED"), "0", "{}", out);
}

/// h. Exit 0 with no result → INCONCLUSIVE_NO_RESULT.
/// h. Exit 0 with no result → INCONCLUSIVE_NO_RESULT.
#[test]
fn exit_zero_without_result_lines_is_no_result() {
    let out = agg("Compiling stellwerk-core\nFinished\n", 0);
    assert_eq!(class_of(&out), "INCONCLUSIVE_NO_RESULT", "{}", out);
    assert_eq!(field_of(&out, "RESULT_LINES"), "0", "{}", out);
}

/// FAIL. Exit 101 without result.
/// FAIL. Exit 101 without result.
#[test]
fn nonzero_exit_without_result_lines_is_fail() {
    let out = agg("error[E0308]: mismatched types\n", 101);
    assert_eq!(class_of(&out), "FAIL", "non-zero code solves: {}", out);
}

/// j. Timeout → FAIL.
/// j. Timeout → FAIL.
#[test]
fn timeout_is_fail() {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("python3")
        .arg(script())
        .args(["aggregate", "--exit-code", "0", "--timed-out"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n")
        .expect("write");
    let out = child.wait_with_output().expect("wait");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(
        class_of(&stdout),
        "FAIL",
        "timeout is stronger than any number of tests: {}",
        stdout
    );
}

/// k. Skipping sandbox and shell → UNSUPPORTED_COMMAND.
/// l. Discovery without a recognized list → selected_by_list=null, not null.
#[test]
fn unusable_discovery_is_null_not_zero() {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = Command::new("python3")
        .arg(script())
        .args(["aggregate", "--exit-code", "0"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"running 0 tests\n")
        .expect("write");
    let out = child.wait_with_output().expect("wait");
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        stdout.contains("SELECTED_BY_LIST=null"),
        "a false discovery must be null, not zero: {}",
        stdout
    );
    assert!(
        !stdout.contains("CLASS=INCONCLUSIVE_ZERO_EXECUTED"),
        "False INCONCLUSIVE: Forbidden. {}",
        stdout
    );
}
