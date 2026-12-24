use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use stellwerk_cli::run_registry::{RegistryError, RunId, RunPaths, RunRegistry};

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

fn field_value(stdout: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    stdout
        .split_whitespace()
        .find_map(|token| token.strip_prefix(prefix.as_str()).map(str::to_owned))
}

fn append_marker(path: &Path, text: &str) {
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(path)
        .expect("open log for append");
    writeln!(file, "{text}").expect("append marker");
}

/// Run a command to completion but fail instead of hanging forever: a follow
/// command that never observes a terminal state must trip the deadline.
fn run_bounded(mut command: Command, timeout: Duration) -> Output {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn bounded command");
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait().expect("try wait").is_some() {
            return child.wait_with_output().expect("bounded output");
        }
        assert!(
            Instant::now() < deadline,
            "command did not exit within {timeout:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Detached {
    run_id: String,
    log: PathBuf,
}

impl Drop for Detached {
    fn drop(&mut self) {
        if let Some(run_root) = self.log.parent() {
            fs::remove_dir_all(run_root).ok();
        }
    }
}

struct CliFixture {
    root: PathBuf,
    home: PathBuf,
    pi: PathBuf,
    extension: PathBuf,
    task: PathBuf,
    run_dir: PathBuf,
}

impl CliFixture {
    fn new(label: &str) -> Self {
        let root = temp_root(label);
        let home = root.join("home");
        let config = home.join(".config/stellwerk");
        fs::create_dir_all(&config).expect("config dir");
        fs::write(config.join("model.token"), "token\n").expect("token");
        let workspace = root.join("ws");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("readme.txt"), "fixture\n").expect("workspace file");
        let pi = root.join("pi");
        fs::write(&pi, "#!/bin/sh\nsleep 30\n").expect("pi");
        fs::set_permissions(&pi, fs::Permissions::from_mode(0o755)).expect("pi mode");
        let extension = root.join("ext.ts");
        fs::write(&extension, "// fixture\n").expect("extension");
        let task = root.join("task.toml");
        fs::write(
            &task,
            "[task]\nid = \"cli-detach\"\ngoal = \"sleep\"\nworkspace_ref = \"ws\"\nmodel_ref = \"m\"\npacket = \"G0/check\"\nprofile = \"pi\"\nevidence_policy = \"e\"\n\n[task.limits]\nmax_files = 1\nmax_diff_lines = 1\ntimeout_seconds = 60\nmax_retries = 0\ncontext_budget_tokens = 1\ndata_class = \"internal\"\n",
        )
        .expect("task");
        let run_dir = root.join("runs");
        Self {
            root,
            home,
            pi,
            extension,
            task,
            run_dir,
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stellwerk"));
        command
            .env("HOME", &self.home)
            .env("PI_BIN", &self.pi)
            .env("STELLWERK_PI_EXTENSION", &self.extension)
            .env("STELLWERK_MODEL_BASE_URL", "http://127.0.0.1:9/v1")
            .env("STELLWERK_MODEL_ID", "test-model")
            .env_remove("STELLWERK_MODEL_TOKEN_FILE")
            .env("STELLWERK_RUN_DIR", &self.run_dir);
        command
    }

    fn detach(&self) -> Detached {
        let output = self
            .command()
            .arg("run")
            .arg("--detach")
            .arg(&self.task)
            .output()
            .expect("detach run");
        assert!(
            output.status.success(),
            "detach failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        let run_id = field_value(&stdout, "run").expect("run id");
        let log = PathBuf::from(field_value(&stdout, "log").expect("log path"));
        Detached { run_id, log }
    }

    fn cancel(&self, run_id: &str) {
        let output = self
            .command()
            .arg("cancel")
            .arg(run_id)
            .output()
            .expect("cancel");
        assert!(
            output.status.success(),
            "cancel failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("cancelled"));
    }
}

impl Drop for CliFixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.root).ok();
    }
}

fn paths_with_log(run_root: &Path, log: PathBuf) -> RunPaths {
    RunPaths {
        run_root: run_root.to_path_buf(),
        workspace: run_root.join("work"),
        tmp: run_root.join("tmp"),
        socket_dir: run_root.join("sock"),
        receipt_store: run_root.join("receipts.db"),
        ledger: run_root.join("evidence.db"),
        log,
    }
}

#[test]
fn cli_logs_content_follow_and_missing() {
    let fixture = CliFixture::new("logs");
    let detached = fixture.detach();
    fixture.cancel(&detached.run_id);
    let marker = format!("marker-{}", std::process::id());
    append_marker(&detached.log, &marker);

    let output = fixture
        .command()
        .arg("logs")
        .arg(&detached.run_id)
        .output()
        .expect("logs");
    assert!(output.status.success(), "logs failed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&marker), "logs must return content");

    let mut command = fixture.command();
    command.arg("logs").arg("-f").arg(&detached.run_id);
    let output = run_bounded(command, Duration::from_secs(5));
    assert!(output.status.success(), "logs -f failed: {output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(&marker), "logs -f must emit content");

    fs::remove_file(&detached.log).expect("remove log");
    let output = fixture
        .command()
        .arg("logs")
        .arg(&detached.run_id)
        .output()
        .expect("logs after delete");
    assert!(
        !output.status.success(),
        "logs must fail when the log is missing"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("RunNoLog"),
        "stderr must report RunNoLog: {stderr}"
    );
}

#[test]
fn read_log_rejects_unsafe_paths_and_missing_parent() {
    let root = temp_root("log-paths");
    let registry = RunRegistry::open(&root.join("registry")).expect("open registry");
    let run_root = root.join("run");
    fs::create_dir_all(&run_root).expect("run root");
    let outside = root.join("outside");
    fs::create_dir_all(&outside).expect("outside dir");
    let outside_log = outside.join("run.log");
    fs::write(&outside_log, "secret\n").expect("outside log");

    let outside_run = RunId::generate();
    registry
        .insert_starting(
            &outside_run,
            "task-1",
            &paths_with_log(&run_root, outside_log.clone()),
            "none",
        )
        .expect("insert outside run");
    assert!(
        matches!(
            registry.read_log(&outside_run),
            Err(RegistryError::Invalid(_))
        ),
        "existing log outside the run root must be Invalid"
    );

    let symlink_run = RunId::generate();
    let symlink_paths = paths_with_log(&run_root, run_root.join("run.log"));
    std::os::unix::fs::symlink(&outside_log, &symlink_paths.log).expect("symlink log");
    registry
        .insert_starting(&symlink_run, "task-1", &symlink_paths, "none")
        .expect("insert symlink run");
    assert!(
        matches!(
            registry.read_log(&symlink_run),
            Err(RegistryError::Invalid(_))
        ),
        "symlink escaping the run root must be Invalid"
    );

    let missing_parent_run = RunId::generate();
    registry
        .insert_starting(
            &missing_parent_run,
            "task-1",
            &paths_with_log(&run_root, run_root.join("gone").join("run.log")),
            "none",
        )
        .expect("insert missing parent run");
    assert!(
        matches!(
            registry.read_log(&missing_parent_run),
            Err(RegistryError::NoLog(_))
        ),
        "missing log parent must be NoLog, not a panic"
    );

    fs::remove_dir_all(root).ok();
}
