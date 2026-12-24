//! M5/packet-02a specification: session start and fixture engine contract.
//!
//! Checks the honesty of the report: a path that doesn't exist gives `available=false` a reason; a working program is inherently working.
//! ; the fixture's note is visible in the report. The fixture, acting as a real engine, but reporting as a real one, `available=true`would give a false green result.
//! The real Pi doesn't appear anywhere: availability is read from metadata, and sessions run on programs that are defined to be present in the system by definition.
//! Run without the program — "there's nothing to run," not
//!
//! Check the honesty of the report: a path that doesn't exist gives
//! a reason; a working program is inherently working. `sh -c` No intentionally: with shell commands.
//! Cannot prove the absence of interpretation, nor distinguish it from the program itself.

use std::process::Command;
use std::time::{Duration, Instant};

use stellwerk_task::m5::{EngineAdapter, EngineError, FixtureEngine, ProbeReport, FIXTURE_ENGINE};

/// The path that does not exist. The name is chosen, not a non-existent directory, but not a directory where it could not appear: the test should not depend on the machine's content.
/// The reason is equally important on both sides of the answer: "accessible without explanation" is silent, and the silence in the incident's resolution is indistinguishable from "no one responded" (law 6).
const MISSING: &str = "/var/tmp/stellwerk-packet-02a/no-such-engine";

#[test]
fn a_program_that_is_not_there_is_unavailable_and_the_reason_names_it() {
    let report = FixtureEngine::new(MISSING)
        .probe()
        .expect("There is no reason for a package to have a \"no reason\" case.");

    assert!(
        !report.is_available(),
        "No program — engine is unavailable."
    );
    assert_eq!(
        report.engine(),
        FIXTURE_ENGINE,
        "Engine name on the report."
    );
    let reason = report.reason();
    assert!(
        reason.contains(MISSING) && reason.len() > MISSING.len(),
        "The reason must state the path and say more than it. {reason:?}"
    );
}

#[test]
fn an_executable_program_is_available_and_the_report_calls_itself_a_fixture() {
    let report = FixtureEngine::new("/bin/true")
        .probe()
        .expect("There is no reason for a package to have a \"no reason\" case.");

    assert!(
        report.is_available(),
        "`/bin/true` There is and it is executable."
    );
    assert!(
        report.engine().contains("fixture"),
        "Note in the name: {:?}",
        report.engine()
    );
    assert!(
        report.reason().contains("fixture"),
        "Note in the reason: {:?}",
        report.reason()
    );
    assert!(
        report.reason().contains("/bin/true"),
        "The reason states the path: {:?}",
        report.reason()
    );
}

/// The last line: the shell that would have expanded it did not start.
/// The difference with the budget is worth a timeout: 30 seconds was not enough for anyone to hold.
#[test]
fn a_report_without_a_reason_is_refused_instead_of_claiming_anything_quietly() {
    for built in [
        ProbeReport::available(FIXTURE_ENGINE, "  "),
        ProbeReport::unavailable(FIXTURE_ENGINE, ""),
    ] {
        match built {
            Err(EngineError::NoReason { engine }) => {
                assert_eq!(engine, FIXTURE_ENGINE, "The engine is named.")
            }
            other => panic!("Report without reason — this is a refusal, not a request. {other:?}"),
        }
    }
}

#[test]
fn a_session_runs_in_the_given_directory_and_passes_arguments_verbatim() {
    let cwd = std::env::temp_dir();
    let fixture = FixtureEngine::new("/bin/true");

    let mut pwd = Command::new("/bin/pwd");
    pwd.current_dir(&cwd);
    let spoke = fixture.session(pwd, Duration::from_secs(5));
    let printed = spoke.expect("Session").stdout;
    assert_eq!(
        std::fs::canonicalize(printed.trim()).expect("`pwd` printed the directory"),
        std::fs::canonicalize(&cwd).expect("The directory exists"),
        "The program was supposed to print the provided directory"
    );

    let mut echo = Command::new("/bin/echo");
    echo.args(["alpha beta", "$HOME"]).current_dir(&cwd);
    let spoke = fixture
        .session(echo, Duration::from_secs(5))
        .expect("Session");
    // `$HOME` The last line: the shell that would have expanded it did not start.
    assert_eq!(
        spoke.stdout, "alpha beta $HOME\n",
        "The arguments were passed literally; stderr: {:?}",
        spoke.stderr
    );
    assert_eq!(spoke.code, Some(0), "The error code");
}

#[test]
fn a_session_that_outlives_its_budget_is_a_timeout_that_stopped_the_process() {
    let budget = Duration::from_millis(200);
    let started = Instant::now();
    let mut sleep = Command::new("/bin/sleep");
    sleep.arg("30");
    let outcome = FixtureEngine::new("/bin/true").session(sleep, budget);

    match outcome {
        Err(EngineError::TimedOut { program, timeout }) => {
            assert_eq!(program, "/bin/sleep", "The culprit is named");
            assert_eq!(timeout, budget, "The budget is named");
        }
        other => panic!("`sleep 30` With a budget of 200ms, we timed out, not {other:?}"),
    }
    // The difference with the budget is worth a timeout: 30 seconds was not enough for anyone to hold.
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "We waited {:?} With a budget of 200ms",
        started.elapsed()
    );
}

#[test]
fn a_launch_without_a_program_is_refused_before_anything_is_launched() {
    let outcome =
        FixtureEngine::new("/bin/true").session(Command::new(""), Duration::from_millis(200));

    match outcome {
        Err(EngineError::EmptyArgv) => {}
        other => panic!("Run without the program — \"there's nothing to run,\" not {other:?}"),
    }
}
