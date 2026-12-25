//! P4.6: runtime `Ask` approvals are parked by seccomp user-notify, not by
//! preflight, and the suspended open resumes only after the human decision.

use std::io::{BufRead, BufReader, Read};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

const STELLWERK: &str = env!("CARGO_BIN_EXE_stellwerk");

fn scratch(tag: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after epoch")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "stellwerk-p46-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&root).expect("scratch root");
    root
}

struct Fixture {
    root: PathBuf,
    work: PathBuf,
    state: PathBuf,
    inbox: PathBuf,
    db: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let root = scratch(tag);
        let work = root.join("work");
        let state = root.join("state");
        let inbox = root.join("inbox");
        std::fs::create_dir_all(&work).expect("work dir");
        std::fs::create_dir_all(&state).expect("state dir");
        let db = root.join("tasks.sqlite");
        std::fs::write(work.join(".env"), "SECRET_TOKEN=do-not-print\n").expect("fixture .env");
        Self {
            root,
            work,
            state,
            inbox,
            db,
        }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(STELLWERK);
        command
            .args(args)
            .env("STELLWERK_DB", &self.db)
            .env("STELLWERK_INBOX", &self.inbox)
            .env_remove("STELLWERK_GUARD_APPROVAL_TIMEOUT_MS")
            .current_dir(&self.work);
        command
    }

    fn guard(&self, timeout_ms: Option<u64>) -> Child {
        let mut command = self.command(&[
            "guard",
            "--workspace",
            self.work.to_str().unwrap(),
            "--state-dir",
            self.state.to_str().unwrap(),
            "--mode",
            "ask",
            "--",
            "/bin/cat",
            ".env",
        ]);
        if let Some(timeout) = timeout_ms {
            command.env("STELLWERK_GUARD_APPROVAL_TIMEOUT_MS", timeout.to_string());
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn guard")
    }

    fn approve(&self, decision: &str, hash: &str) {
        let output = self
            .command(&["approve", decision, hash])
            .stdin(Stdio::null())
            .output()
            .expect("run approve");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "approve {decision} failed: stdout={stdout:?} stderr={stderr:?}"
        );
        assert!(
            stdout.contains(&format!("{decision} {hash}")),
            "unexpected approve stdout: {stdout:?}"
        );
    }
}

fn hash_from_line(line: &str) -> Option<String> {
    let rest = line.split("hash=").nth(1)?;
    let hash: String = rest
        .chars()
        .take_while(|ch| ch.is_ascii_hexdigit())
        .collect();
    (hash.len() == 64).then_some(hash)
}

struct Observed {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
    suspended_hash: Option<String>,
}

fn observe_guard(mut child: Child, on_suspend: impl FnOnce(&str)) -> Observed {
    let stdout = child.stdout.take().expect("guard stdout");
    let mut reader = BufReader::new(stdout);
    let mut out = String::new();
    let mut suspended_hash = None;
    let mut on_suspend = Some(on_suspend);
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line).expect("read guard stdout");
        if read == 0 {
            break;
        }
        out.push_str(&line);
        if let Some(hash) = hash_from_line(&line) {
            assert!(
                line.contains("suspended: approval required"),
                "line: {line:?}"
            );
            assert!(line.contains("rule=guard.secret_read"), "line: {line:?}");
            if let Some(callback) = on_suspend.take() {
                callback(&hash);
            }
            suspended_hash = Some(hash);
        }
    }
    let status = child.wait().expect("wait guard");
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("guard stderr")
        .read_to_string(&mut stderr)
        .expect("read guard stderr");
    Observed {
        status,
        stdout: out,
        stderr,
        suspended_hash,
    }
}

#[test]
fn env_read_suspends_then_approve_allow_resumes_and_prints_secret() {
    let fixture = Fixture::new("allow");
    let child = fixture.guard(Some(5_000));
    let observed = observe_guard(child, |hash| fixture.approve("allow", hash));
    assert!(
        observed.suspended_hash.is_some(),
        "no suspension was printed:\nstdout={}\nstderr={}",
        observed.stdout,
        observed.stderr
    );
    assert_eq!(
        observed.status.code(),
        Some(0),
        "stderr={}",
        observed.stderr
    );
    assert!(
        observed.stdout.contains("confirmed: approval allowed"),
        "stdout={}",
        observed.stdout
    );
    assert!(
        observed.stdout.contains("SECRET_TOKEN=do-not-print"),
        "allowed read did not resume:\nstdout={}\nstderr={}",
        observed.stdout,
        observed.stderr
    );
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[test]
fn env_read_approve_deny_fails_with_rule_id_and_prints_no_secret() {
    let fixture = Fixture::new("deny");
    let child = fixture.guard(Some(5_000));
    let observed = observe_guard(child, |hash| fixture.approve("deny", hash));
    assert!(
        observed.suspended_hash.is_some(),
        "stdout={}",
        observed.stdout
    );
    assert_eq!(
        observed.status.code(),
        Some(3),
        "stdout={}\nstderr={}",
        observed.stdout,
        observed.stderr
    );
    assert!(
        observed.stdout.contains("denied: approval denied")
            && observed.stdout.contains("[guard.secret_read]"),
        "stdout={}",
        observed.stdout
    );
    assert!(
        !observed.stdout.contains("SECRET_TOKEN=do-not-print"),
        "denied read leaked the secret:\nstdout={}",
        observed.stdout
    );
    assert!(
        observed.stderr.contains("Permission denied"),
        "stderr={}",
        observed.stderr
    );
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[test]
fn env_read_without_answer_times_out_as_deny_with_rule_id() {
    let fixture = Fixture::new("timeout");
    let child = fixture.guard(Some(350));
    let observed = observe_guard(child, |_hash| {});
    assert!(
        observed.suspended_hash.is_some(),
        "stdout={}",
        observed.stdout
    );
    assert_eq!(
        observed.status.code(),
        Some(3),
        "stdout={}\nstderr={}",
        observed.stdout,
        observed.stderr
    );
    assert!(
        observed.stdout.contains("denied: approval timed out")
            && observed.stdout.contains("[guard.secret_read]"),
        "stdout={}",
        observed.stdout
    );
    assert!(
        !observed.stdout.contains("SECRET_TOKEN=do-not-print"),
        "timed-out read leaked the secret:\nstdout={}",
        observed.stdout
    );
    assert!(
        observed.stderr.contains("Permission denied"),
        "stderr={}",
        observed.stderr
    );
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[test]
fn missing_non_secret_path_is_not_reported_as_a_secret_denial() {
    let fixture = Fixture::new("missing");
    let mut command = fixture.command(&[
        "guard",
        "--workspace",
        fixture.work.to_str().unwrap(),
        "--state-dir",
        fixture.state.to_str().unwrap(),
        "--mode",
        "ask",
        "--",
        "/bin/cat",
        "missing-dir/plain.txt",
    ]);
    command.env("STELLWERK_GUARD_APPROVAL_TIMEOUT_MS", "300");
    let output = command.stdin(Stdio::null()).output().expect("run guard");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout={stdout} stderr={stderr}"
    );
    assert!(
        !stdout.contains("guard.secret_read"),
        "stdout={stdout} stderr={stderr}"
    );
    assert!(
        !stdout.contains("suspended: approval required"),
        "stdout={stdout}"
    );
    assert!(
        stderr.contains("No such file or directory"),
        "stdout={stdout} stderr={stderr}"
    );
    assert!(
        !stderr.contains("Permission denied"),
        "stdout={stdout} stderr={stderr}"
    );
    let _ = std::fs::remove_dir_all(&fixture.root);
}

#[test]
fn non_secret_open_runs_without_approval_or_suspension() {
    let fixture = Fixture::new("plain");
    std::fs::write(fixture.work.join("plain.txt"), "plain-data\n").expect("plain file");
    let mut command = fixture.command(&[
        "guard",
        "--workspace",
        fixture.work.to_str().unwrap(),
        "--state-dir",
        fixture.state.to_str().unwrap(),
        "--mode",
        "ask",
        "--",
        "/bin/cat",
        "plain.txt",
    ]);
    command.env("STELLWERK_GUARD_APPROVAL_TIMEOUT_MS", "300");
    let output = command.stdin(Stdio::null()).output().expect("run guard");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "stdout={stdout} stderr={stderr}");
    assert!(stdout.contains("plain-data"), "stdout={stdout}");
    assert!(
        !stdout.contains("suspended: approval required"),
        "stdout={stdout}"
    );
    let _ = std::fs::remove_dir_all(&fixture.root);
}
