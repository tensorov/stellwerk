use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use stellwerk_cli::run_registry::{
    CancelOutcome, CleanupState, ProcessIdentity, RegistryError, RunId, RunPaths, RunRegistry,
    RunState,
};

fn temp_root(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "stellwerk-run-registry-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&root).expect("create test root");
    root
}

fn registry(root: &Path) -> RunRegistry {
    RunRegistry::open(root).expect("open registry")
}

fn paths(root: &Path) -> RunPaths {
    RunPaths::create(root.join("run")).expect("create run paths")
}

fn sleep_child() -> Child {
    let mut command = Command::new("sleep");
    command.arg("30");
    command.process_group(0);
    command.spawn().expect("spawn sleep")
}

/// Kills and reaps a still-running child on drop so a failed assertion cannot
/// leak a `sleep 30` process. If the child was already reaped, the cached exit
/// status makes this a no-op (never signals a recycled pid).
struct ChildGuard {
    child: Child,
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Guards a child that leads its own process group (spawned with
/// `process_group(0)`). On drop — including on a panicking assertion — it kills
/// the whole group and reaps the leader, so `sleep`/`sh` children cannot leak.
///
/// Once `wait` consumes the handle, drop is a no-op: it never signals a group
/// id that could since have been recycled.
struct GroupGuard {
    child: Option<Child>,
    pgid: u32,
}

impl GroupGuard {
    fn new(child: Child) -> Self {
        let pgid = child.id();
        Self {
            child: Some(child),
            pgid,
        }
    }

    fn pid(&self) -> u32 {
        self.pgid
    }

    fn child(&self) -> &Child {
        self.child.as_ref().expect("guarded child")
    }

    fn still_running(&mut self) -> bool {
        matches!(
            self.child.as_mut().map(|child| child.try_wait()),
            Some(Ok(None))
        )
    }

    /// Reap the leader. Consumes the guard so its `Drop` does not signal the
    /// (now reusable) group id.
    fn wait(mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
    }
}

impl Drop for GroupGuard {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        // `try_wait` returns `Ok(None)` only while the leader is alive; a
        // reaped leader (`Ok(Some)`) must not have its group signalled again.
        if let Ok(None) = child.try_wait() {
            let _ = Command::new("kill")
                .arg("-KILL")
                .arg("--")
                .arg(format!("-{}", self.pgid))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Liveness probe for a whole process group: `kill -0 -- -<pgid>` reports
/// success while any member exists, and a non-zero status once the group is
/// empty.
fn group_alive(pgid: u32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg("--")
        .arg(format!("-{pgid}"))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn start_ticks(pid: u32) -> u64 {
    let raw = fs::read_to_string(format!("/proc/{pid}/stat")).expect("read stat");
    let close = raw.rfind(')').expect("comm terminator");
    let fields: Vec<&str> = raw[close + 1..].split_whitespace().collect();
    fields[19].parse().expect("start ticks")
}

fn register_live(registry: &RunRegistry, run_id: &RunId, paths: &RunPaths, child: &Child) {
    registry
        .insert_starting(run_id, "task-1", paths, "none")
        .expect("insert");
    registry
        .set_process(run_id, child.id(), child.id(), start_ticks(child.id()))
        .expect("set process");
    registry
        .mark_running(run_id, &paths.receipt_store, &paths.ledger)
        .expect("mark running");
}

#[test]
fn starting_running_cancelled_roundtrip() {
    let root = temp_root("roundtrip");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();
    registry
        .insert_starting(&run_id, "task-1", &paths, "bwrap")
        .expect("insert");
    registry
        .mark_running(&run_id, &paths.receipt_store, &paths.ledger)
        .expect("running");
    registry
        .mark_terminal(&run_id, RunState::Cancelled, None, Some("operator"))
        .expect("terminal");

    let record = registry.get(&run_id).expect("get").expect("record");
    assert_eq!(record.state, RunState::Cancelled);
    assert_eq!(record.detail.as_deref(), Some("operator"));
    fs::remove_dir_all(root).ok();
}

#[test]
fn missing_run_is_not_already_cancelled() {
    let root = temp_root("missing");
    let registry = registry(&root);
    let run_id = RunId::generate();
    match registry.cancel(&run_id) {
        Err(RegistryError::NotFound(_)) => {}
        other => panic!("expected NotFound, got {other:?}"),
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn double_cancel_is_idempotent() {
    let root = temp_root("double");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();
    let guard = GroupGuard::new(sleep_child());
    register_live(&registry, &run_id, &paths, guard.child());

    assert_eq!(
        registry.cancel(&run_id).expect("first cancel"),
        CancelOutcome::Cancelled
    );
    guard.wait();
    let first = registry.get(&run_id).expect("get").expect("record");
    assert_eq!(first.state, RunState::Cancelled);
    assert_eq!(first.cleanup, CleanupState::Done);

    assert_eq!(
        registry.cancel(&run_id).expect("second cancel"),
        CancelOutcome::AlreadyTerminal(RunState::Cancelled)
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn stale_pid_is_not_signalled() {
    let root = temp_root("stale");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();
    let mut guard = GroupGuard::new(sleep_child());
    let pid = guard.pid();
    registry
        .insert_starting(&run_id, "task-1", &paths, "none")
        .expect("insert");
    let wrong = start_ticks(pid) + 1;
    registry
        .set_process(&run_id, pid, pid, wrong)
        .expect("set process");
    registry
        .mark_running(&run_id, &paths.receipt_store, &paths.ledger)
        .expect("running");

    match registry.cancel(&run_id).expect("cancel") {
        CancelOutcome::Lost(_) => {}
        other => panic!("expected Lost, got {other:?}"),
    }
    let record = registry.get(&run_id).expect("get").expect("record");
    assert_eq!(record.state, RunState::Lost);
    assert!(
        record
            .detail
            .as_deref()
            .unwrap_or_default()
            .contains("reused"),
        "Lost detail must explain the stale identity: {:?}",
        record.detail
    );
    assert!(
        guard.still_running(),
        "sleep must survive a stale identity cancel"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn detached_sleep_cancel_removes_whole_process_group() {
    let root = temp_root("cancel-group");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();
    let mut guard = GroupGuard::new(sleep_child());
    register_live(&registry, &run_id, &paths, guard.child());

    let record = registry.get(&run_id).expect("get").expect("record");
    let pid = record.pid.expect("pid recorded");
    let pgid = record.pgid.expect("pgid recorded");
    assert_eq!(pid, pgid, "process_group(0) child leads its own group");
    assert!(guard.still_running(), "sleep must be running before cancel");
    assert!(
        ProcessIdentity::capture(pid).expect("capture").is_some(),
        "live sleep must have an identity before cancel"
    );

    assert_eq!(
        registry.cancel(&run_id).expect("cancel"),
        CancelOutcome::Cancelled
    );

    // Reap the leader before asserting absence: until the parent reaps it the
    // exited child lingers as a zombie under /proc/<pid>.
    guard.wait();
    assert!(
        ProcessIdentity::capture(pid)
            .expect("capture after cancel")
            .is_none(),
        "cancelled process {pid} must be gone"
    );
    assert!(!group_alive(pgid), "process group {pgid} must be gone");
    let record = registry.get(&run_id).expect("get").expect("record");
    assert_eq!(record.state, RunState::Cancelled);
    fs::remove_dir_all(root).ok();
}

#[test]
fn sigterm_ignoring_process_is_killed_after_grace() {
    let root = temp_root("sigterm-ignore");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();

    let ready = root.join("term-ignored");
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg("trap '' TERM; : > \"$1\"; while :; do sleep 1; done")
        .arg("sh")
        .arg(&ready);
    command.process_group(0);
    let mut guard = GroupGuard::new(command.spawn().expect("spawn sh"));
    register_live(&registry, &run_id, &paths, guard.child());
    let pid = guard.pid();

    // The trap must be installed before SIGTERM arrives, otherwise the shell
    // takes the default disposition and dies immediately instead of consuming
    // the grace period.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        assert!(
            Instant::now() < deadline,
            "sh never installed the TERM trap"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(guard.still_running(), "sh must be running before cancel");

    let started = Instant::now();
    let outcome = registry.cancel(&run_id).expect("cancel");
    let elapsed = started.elapsed();

    assert_eq!(outcome, CancelOutcome::Cancelled);
    assert!(
        elapsed >= Duration::from_secs(5),
        "SIGTERM-ignoring process must consume the full 5s grace before SIGKILL, took {elapsed:?}"
    );
    guard.wait();
    assert!(
        ProcessIdentity::capture(pid)
            .expect("capture after kill")
            .is_none(),
        "SIGKILLed process {pid} must be gone"
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn cleanup_removes_ephemeral_and_keeps_evidence() {
    let root = temp_root("cleanup");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();
    fs::write(paths.workspace.join("artifact"), "work").expect("work file");
    fs::write(paths.tmp.join("artifact"), "tmp").expect("tmp file");
    fs::write(paths.socket_dir.join("model.sock"), "sock").expect("sock file");
    fs::write(&paths.receipt_store, "receipts").expect("receipts");
    fs::write(&paths.ledger, "evidence").expect("ledger");
    fs::write(&paths.log, "log").expect("log");

    registry
        .insert_starting(&run_id, "task-1", &paths, "bwrap")
        .expect("insert");
    registry.cleanup(&run_id).expect("cleanup");

    assert!(!paths.workspace.exists());
    assert!(!paths.tmp.exists());
    assert!(!paths.socket_dir.exists());
    assert!(paths.receipt_store.exists());
    assert!(paths.ledger.exists());
    assert!(paths.log.exists());
    fs::remove_dir_all(root).ok();
}

#[test]
fn detach_records_starting_and_log() {
    let root = temp_root("detach");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();
    let mut command = Command::new("sleep");
    command.arg("30");
    registry
        .spawn_detached(&run_id, "task-1", &paths, &mut command)
        .expect("spawn detached");

    let record = registry.get(&run_id).expect("get").expect("record");
    assert_eq!(record.state, RunState::Starting);
    assert!(record.pid.is_some());
    assert!(paths.log.exists());

    assert_eq!(
        registry.cancel(&run_id).expect("cancel"),
        CancelOutcome::Cancelled
    );
    fs::remove_dir_all(root).ok();
}

#[test]
fn register_self_records_current_process_identity() {
    let root = temp_root("self");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();
    registry
        .insert_starting(&run_id, "task-1", &paths, "none")
        .expect("insert");
    registry.register_self(&run_id).expect("register self");

    let record = registry.get(&run_id).expect("get").expect("record");
    assert_eq!(record.pid, Some(std::process::id()));
    assert!(record.pid_start_ticks.is_some());
    assert!(record.pgid.is_some());
    fs::remove_dir_all(root).ok();
}

#[test]
fn no_log_is_not_empty_success() {
    let root = temp_root("nolog");
    let registry = registry(&root);
    let paths = paths(&root);
    let run_id = RunId::generate();
    registry
        .insert_starting(&run_id, "task-1", &paths, "none")
        .expect("insert");

    match registry.read_log(&run_id) {
        Err(RegistryError::NoLog(_)) => {}
        other => panic!("expected NoLog, got {other:?}"),
    }
    fs::remove_dir_all(root).ok();
}

#[test]
fn live_child_identity_stays_alive_and_matches_itself() {
    let guard = ChildGuard {
        child: sleep_child(),
    };
    let pid = guard.child.id();
    let identity = ProcessIdentity::capture(pid)
        .expect("capture live child")
        .expect("live child has identity");
    let again = ProcessIdentity::capture(pid)
        .expect("recapture live child")
        .expect("live child still has identity");

    assert_eq!(identity.pid, pid);
    assert_eq!(
        identity.pgid, pid,
        "process_group(0) makes the child its own group leader"
    );
    assert!(identity.is_alive().expect("alive check"));
    assert!(
        identity.same_as(&again),
        "two captures of one process must match"
    );
}

#[test]
fn stale_start_ticks_are_not_alive_and_do_not_kill_the_child() {
    let mut guard = ChildGuard {
        child: sleep_child(),
    };
    let identity = ProcessIdentity::capture(guard.child.id())
        .expect("capture")
        .expect("identity");
    let reused = ProcessIdentity {
        start_ticks: identity.start_ticks + 1,
        ..identity
    };

    assert!(
        !reused.is_alive().expect("alive check"),
        "a reused pid with stale ticks must report not alive"
    );
    assert!(
        !reused.same_as(&identity),
        "different start ticks is a different process"
    );
    assert!(
        guard.child.try_wait().expect("try wait").is_none(),
        "sleep must survive a stale identity check"
    );
}

#[test]
fn killed_child_is_not_alive_even_while_a_zombie() {
    let mut guard = ChildGuard {
        child: sleep_child(),
    };
    let identity = ProcessIdentity::capture(guard.child.id())
        .expect("capture")
        .expect("identity");
    guard.child.kill().expect("kill child");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match identity.is_alive() {
            Ok(false) => break,
            Ok(true) => assert!(
                Instant::now() < deadline,
                "killed child still reported alive"
            ),
            Err(error) => panic!("alive check failed: {error:?}"),
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    let _ = guard.child.wait();
    assert!(
        !identity.is_alive().expect("alive check after reap"),
        "reaped child must not be alive"
    );
}

#[test]
fn capture_of_reaped_pid_is_none() {
    let mut child = sleep_child();
    let pid = child.id();
    let _ = child.kill();
    let _ = child.wait();

    let captured = ProcessIdentity::capture(pid).expect("capture reaped pid");
    assert!(captured.is_none(), "a reaped pid has no identity");
}

#[cfg(not(target_os = "linux"))]
#[test]
fn missing_proc_is_unsupported_not_alive_or_dead() {
    match ProcessIdentity::capture(std::process::id()) {
        Err(RegistryError::Unsupported(_)) => {}
        other => panic!("expected Unsupported from capture, got {other:?}"),
    }
    let identity = ProcessIdentity {
        pid: std::process::id(),
        pgid: 0,
        start_ticks: 0,
    };
    match identity.is_alive() {
        Err(RegistryError::Unsupported(_)) => {}
        other => panic!("expected Unsupported from is_alive, got {other:?}"),
    }
}
