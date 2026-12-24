//! Specification N1-03: The adapter executes the PREPARED sandbox-launch.
//!
//! Before N1-03, the adapter compiled the command itself (`Command::new(program)`), and `bwrap` with
//! `env_clear` the remaining decorations: they could be called, and no one would have noticed.
//! Here, the reverse check is performed: the command is compiled by the sandbox, the adapter only executes it,
//! and the environment is set up before the run and is empty, if the invoking party does not grant permission.
//!
//! Tests run on programs that are present in the system (`echo`, `env`), and
//! require `bwrap`: without it, isolation cannot be proven, and the test must fail
//! and not pass green on a bare `Command::new`.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use stellwerk_task::m5::sandbox_bwrap::Sandbox;
use stellwerk_task::m5::{EngineAdapter, FixtureEngine};

const WINDOW: Duration = Duration::from_secs(60);
const BUDGET: Duration = Duration::from_secs(30);

/// System catalogs read. Empty list would cause `bwrap` to not find the program
/// (`execvp: No such file or directory`), and the test would fail.
fn system_dirs() -> Vec<PathBuf> {
    ["/usr", "/bin", "/lib", "/lib64", "/etc"]
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect()
}

/// The first existing path in the list. The test should not depend on where it is.
/// The second existing path in the list. The test should not depend on where it is. `echo` on this machine.
fn in_system(names: &[&str]) -> PathBuf {
    names
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("There is no one of them. {names:?}"))
}

fn fixture_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("sw-n1-03-{tag}-{}", std::process::id()))
}

fn sandbox_at(root: &Path) -> Sandbox {
    Sandbox {
        work: root.join("work"),
        tmp: root.join("tmp"),
        read_only: system_dirs(),
        window: WINDOW,
    }
}

fn as_text(arg: &OsStr) -> String {
    arg.to_string_lossy().into_owned()
}

#[test]
fn the_adapter_executes_the_prepared_bwrap_launch() {
    let root = fixture_root("prepared");
    let sandbox = sandbox_at(&root);
    std::fs::create_dir_all(&sandbox.work).expect("work");
    std::fs::create_dir_all(&sandbox.tmp).expect("tmp");
    let echo = in_system(&["/usr/bin/echo", "/bin/echo"]);

    let mut launch = sandbox
        .command(&sandbox.work, &echo, &["hello"], BUDGET)
        .expect("Inside the working copy, the run is allowed.");

    // Prepared launch is not the bare bwrap-argv, but a full one. `Command::new(program)`.
    let argv: Vec<String> = launch.get_args().map(as_text).collect();
    let dump = format!("{argv:?}");
    assert!(argv.contains(&"--unshare-net".to_owned()), "{dump}");
    assert!(argv.iter().any(|a| a == "--ro-bind"), "{dump}");
    assert_eq!(launch.get_program().to_string_lossy(), "bwrap", "{dump}");

    launch.env_clear();
    let outcome = FixtureEngine::new("/bin/true")
        .session(launch, BUDGET)
        .expect("Session");
    assert_eq!(outcome.code, Some(0), "stderr: {:?}", outcome.stderr);
    assert_eq!(outcome.stdout, "hello\n");
}

#[test]
fn the_prepared_launch_runs_with_an_empty_environment() {
    let root = fixture_root("env");
    let sandbox = sandbox_at(&root);
    std::fs::create_dir_all(&sandbox.work).expect("work");
    std::fs::create_dir_all(&sandbox.tmp).expect("tmp");
    let env = in_system(&["/usr/bin/env", "/bin/env"]);

    let mut launch = sandbox
        .command(&sandbox.work, &env, &[], BUDGET)
        .expect("Permission granted.");
    launch.env_clear();

    let outcome = FixtureEngine::new("/bin/true")
        .session(launch, BUDGET)
        .expect("Session");
    assert_eq!(outcome.code, Some(0), "stderr: {:?}", outcome.stderr);
    // `env_clear` Removed inherited environment. `bwrap` It sets itself. `PWD` Until
    // `--chdir` — this is the only thing that remains; any other line would mean that the parent environment has run in the sandbox.
    // Write down the steps of the run in the journal.
    let leaked: Vec<&str> = outcome
        .stdout
        .lines()
        .filter(|line| !line.starts_with("PWD="))
        .collect();
    assert!(
        leaked.is_empty(),
        "The inherited environment has completed: {leaked:?}"
    );
}

#[test]
fn a_process_killed_by_a_signal_has_no_exit_code_and_is_not_a_success() {
    let mut kill = Command::new("/bin/sh");
    kill.args(["-c", "kill -9 $$"]);

    let outcome = FixtureEngine::new("/bin/true")
        .session(kill, Duration::from_secs(5))
        .expect("Session");

    assert_eq!(
        outcome.code, None,
        "The killed signal process does not have a code to terminate."
    );
}

#[test]
fn sandbox_worker_session_prepares_bwrap_and_explicit_environment() {
    use stellwerk_task::orchestrator::SandboxWorker;

    let root = fixture_root("worker-session");
    let sandbox = sandbox_at(&root);
    std::fs::create_dir_all(&sandbox.work).expect("work");
    std::fs::create_dir_all(&sandbox.tmp).expect("tmp");
    let env = in_system(&["/usr/bin/env", "/bin/env"]);
    let environment = vec![("STELLWERK_EXPLICIT".to_owned(), "yes".to_owned())];
    let worker = SandboxWorker::new(
        FixtureEngine::new("/bin/true"),
        sandbox.clone(),
        &env,
        Vec::new(),
        BUDGET,
        environment.clone(),
    );
    let outcome = worker
        .run_session(&environment)
        .expect("worker prepares and runs the session");
    assert_eq!(outcome.code, Some(0), "stderr: {}", outcome.stderr);
    assert!(outcome
        .stdout
        .lines()
        .any(|line| line == "STELLWERK_EXPLICIT=yes"));
    assert!(
        !outcome
            .stdout
            .lines()
            .any(|line| line.starts_with("ANTHROPIC_API_KEY=")),
        "host environment leaked into worker session: {}",
        outcome.stdout
    );
    let _ = std::fs::remove_dir_all(&root);
}
