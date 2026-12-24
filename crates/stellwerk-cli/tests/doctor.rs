use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn scratch(label: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "stellwerk-doctor-{label}-{}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
}

fn stub(path: &Path) {
    fs::write(path, "#!/bin/sh\nexit 0\n").expect("stub");
    set_mode(path, 0o755);
}

const CHECK_NAMES: [&str; 10] = [
    "bwrap",
    "kernel.userns",
    "git",
    "pi",
    "extension",
    "policy",
    "endpoint",
    "keys",
    "token",
    "model",
];

struct Fixture {
    root: PathBuf,
    bin: PathBuf,
    home: PathBuf,
    config: PathBuf,
    extension: PathBuf,
    token: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let root = scratch(label);
        let bin = root.join("bin");
        let home = root.join("home");
        let config = root.join("config");
        let stellwerk_config = config.join("stellwerk");
        fs::create_dir_all(&bin).expect("bin dir");
        fs::create_dir_all(&home).expect("home dir");
        fs::create_dir_all(&stellwerk_config).expect("config dir");
        for program in ["bwrap", "git", "pi"] {
            stub(&bin.join(program));
        }
        let extension = root.join("stellwerk_transport.ts");
        fs::write(&extension, "// fixture extension\n").expect("extension");
        let token = stellwerk_config.join("model.token");
        fs::write(&token, "demo-token\n").expect("token");
        set_mode(&token, 0o600);
        Self {
            root,
            bin,
            home,
            config,
            extension,
            token,
        }
    }

    fn healthy(label: &str) -> Self {
        let fixture = Self::new(label);
        let out = fixture.fix();
        assert!(
            out.status.success(),
            "doctor --fix failed: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        fixture
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stellwerk"));
        command
            .arg("doctor")
            .env("PATH", &self.bin)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.config)
            .env("PI_BIN", self.bin.join("pi"))
            .env("STELLWERK_PI_EXTENSION", &self.extension)
            .env("STELLWERK_MODEL_BASE_URL", "https://model.example/v1")
            .env("STELLWERK_MODEL_ID", "test-model")
            .env_remove("STELLWERK_MODEL_TOKEN_FILE")
            .env_remove("STELLWERK_POLICY");
        command
    }

    fn run(&self) -> Output {
        self.command().output().expect("run doctor")
    }

    fn fix(&self) -> Output {
        let mut command = self.command();
        command.arg("--fix");
        command.output().expect("run doctor --fix")
    }

    fn policy_path(&self) -> PathBuf {
        self.config.join("stellwerk").join("policy.toml")
    }

    fn key_path(&self) -> PathBuf {
        self.config.join("stellwerk").join("receipt.key")
    }

    fn public_key_path(&self) -> PathBuf {
        self.config.join("stellwerk").join("receipt.pub")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn state(output: &Output, name: &str) -> String {
    let stdout = stdout(output);
    let prefix = format!("{name}: ");
    let line = stdout
        .lines()
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| panic!("missing `{prefix}` in stdout: {stdout}"));
    line[prefix.len()..]
        .split_whitespace()
        .next()
        .expect("state token")
        .to_owned()
}

fn assert_state(output: &Output, name: &str, expected: &str) {
    assert_eq!(
        state(output, name),
        expected,
        "stdout: {}\nstderr: {}",
        stdout(output),
        stderr(output)
    );
}

fn error_code(output: &Output) -> String {
    let stderr = stderr(output);
    let body = stderr
        .trim()
        .strip_prefix("error: ")
        .unwrap_or_else(|| panic!("stderr has no error line: {stderr}"));
    body.split('[').next().unwrap_or(body).to_owned()
}

#[test]
fn healthy_host_reports_ok_for_every_check() {
    let fixture = Fixture::healthy("healthy");
    let out = fixture.run();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    for name in CHECK_NAMES {
        assert_state(&out, name, "Ok");
    }
    assert!(out.stderr.is_empty());
}

#[test]
fn doctor_fix_creates_default_policy_and_keys_in_xdg() {
    let fixture = Fixture::new("fix");
    let out = fixture.fix();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(stdout(&out).contains("fix: created"));

    let policy = fixture.policy_path();
    assert!(policy.is_file());
    let parsed = stellwerk_task::runner::PolicyManifest::parse(
        &fs::read_to_string(&policy).expect("policy"),
    )
    .expect("default policy parses");
    assert!(!parsed.policy_id.is_empty());

    let key = fixture.key_path();
    assert!(key.is_file());
    assert_eq!(
        fs::metadata(&key)
            .expect("key metadata")
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let public = fixture.public_key_path();
    let public_text = fs::read_to_string(&public).expect("public key");
    assert_eq!(public_text.trim().len(), 64);
    assert!(public_text.trim().chars().all(|c| c.is_ascii_hexdigit()));

    let out = fixture.run();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_state(&out, "policy", "Ok");
    assert_state(&out, "keys", "Ok");
    assert_state(&out, "model", "Ok");
}

#[test]
fn doctor_fix_creates_missing_xdg_key_directory_with_explicit_policy() {
    let fixture = Fixture::new("fix-explicit-policy");
    fs::remove_dir_all(fixture.config.join("stellwerk")).expect("remove config dir");
    let explicit = fixture.root.join("custom-policy.toml");
    let out = fixture
        .command()
        .arg("--fix")
        .arg("--policy")
        .arg(&explicit)
        .output()
        .expect("run doctor");
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        stdout(&out),
        stderr(&out)
    );
    assert!(explicit.is_file());
    assert!(fixture.key_path().is_file());
    assert!(fixture.public_key_path().is_file());
}

#[test]
fn doctor_fix_is_idempotent_and_preserves_existing_files() {
    let fixture = Fixture::healthy("fix-twice");
    let policy_before = fs::read(fixture.policy_path()).expect("policy");
    let key_before = fs::read(fixture.key_path()).expect("key");
    let out = fixture.fix();
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert!(!stdout(&out).contains("fix: created"));
    assert_eq!(
        fs::read(fixture.policy_path()).expect("policy"),
        policy_before
    );
    assert_eq!(fs::read(fixture.key_path()).expect("key"), key_before);
}

#[test]
fn empty_environment_reports_needs_model_and_missing_tools_without_failing() {
    let fixture = Fixture::new("empty");
    fs::remove_file(fixture.bin.join("bwrap")).expect("remove bwrap");
    fs::remove_file(fixture.bin.join("git")).expect("remove git");
    fs::remove_file(fixture.bin.join("pi")).expect("remove pi");
    fs::remove_file(&fixture.token).expect("remove token");
    let out = fixture
        .command()
        .env_remove("PI_BIN")
        .env_remove("STELLWERK_PI_EXTENSION")
        .env_remove("STELLWERK_MODEL_BASE_URL")
        .env_remove("STELLWERK_MODEL_ID")
        .output()
        .expect("run doctor");
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        stdout(&out),
        stderr(&out)
    );
    assert_state(&out, "bwrap", "Missing");
    assert_state(&out, "git", "Missing");
    assert_state(&out, "policy", "Missing");
    assert_state(&out, "keys", "Missing");
    assert_state(&out, "pi", "needs-model");
    assert_state(&out, "extension", "needs-model");
    assert_state(&out, "token", "needs-model");
    assert_state(&out, "model", "needs-model");

    let text = stdout(&out);
    for expected in [
        "apt-get install bubblewrap",
        "pacman -S bubblewrap",
        "apt-get install git",
        "pacman -S git",
        "stellwerk doctor --fix",
        "PI_BIN=",
        "STELLWERK_PI_EXTENSION=/absolute/path/to/stellwerk_transport.ts",
        "model.token",
        "hint:",
    ] {
        assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
    }
}

#[test]
fn missing_host_tools_and_unset_model_have_actionable_hints() {
    let fixture = Fixture::healthy("hints");
    fs::remove_file(fixture.bin.join("bwrap")).expect("remove bwrap");
    fs::remove_file(fixture.bin.join("git")).expect("remove git");
    let out = fixture
        .command()
        .env_remove("PI_BIN")
        .env_remove("STELLWERK_PI_EXTENSION")
        .output()
        .expect("run doctor");
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    assert_state(&out, "bwrap", "Missing");
    assert_state(&out, "git", "Missing");
    assert_state(&out, "pi", "needs-model");
    assert_state(&out, "extension", "needs-model");
    assert_state(&out, "policy", "Ok");
    assert_state(&out, "keys", "Ok");
    let text = stdout(&out);
    assert!(text.contains("apt-get install bubblewrap"));
    assert!(text.contains("sudo pacman -S git"));
    assert!(text.contains("set `PI_BIN="));
    assert!(text.contains("export STELLWERK_PI_EXTENSION"));
}

#[test]
fn non_executable_tools_are_unsupported_with_executable_hints() {
    let fixture = Fixture::healthy("unsupported");
    for program in ["bwrap", "git", "pi"] {
        set_mode(&fixture.bin.join(program), 0o644);
    }
    let out = fixture.run();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        stdout(&out),
        stderr(&out)
    );
    assert_state(&out, "bwrap", "Unsupported");
    assert_state(&out, "git", "Unsupported");
    assert_state(&out, "pi", "needs-model");
    assert_state(&out, "model", "needs-model");
    assert!(stdout(&out).contains("chmod +x"));
}

#[test]
fn invalid_policy_is_unsupported_and_fails() {
    let fixture = Fixture::healthy("bad-policy");
    fs::write(fixture.policy_path(), "this is not toml = [").expect("bad policy");
    let out = fixture.run();
    assert!(!out.status.success());
    assert_state(&out, "policy", "Unsupported");
    assert_eq!(error_code(&out), "unsupported_policy_file");
    assert!(stderr(&out).contains("hint:"));
}

#[test]
fn invalid_signing_key_is_unsupported_and_fix_refuses_to_overwrite_it() {
    let fixture = Fixture::healthy("bad-key");
    fs::write(fixture.key_path(), "not a pkcs8 key").expect("bad key");
    let out = fixture.run();
    assert!(!out.status.success());
    assert_state(&out, "keys", "Unsupported");
    assert_eq!(error_code(&out), "unsupported_signing_key");
    assert!(stderr(&out).contains("hint:"));

    let out = fixture.fix();
    assert!(!out.status.success());
    assert_eq!(error_code(&out), "unsupported_signing_key");
    assert_eq!(
        fs::read_to_string(fixture.key_path()).expect("key still there"),
        "not a pkcs8 key"
    );
}

#[test]
fn secret_environment_values_never_appear_in_output() {
    let fixture = Fixture::healthy("secrets");
    let secret = "sk-live-DO-NOT-PRINT-0123456789";
    fs::remove_file(fixture.bin.join("git")).expect("remove git");
    let out = fixture
        .command()
        .env("STELLWERK_API_KEY", secret)
        .env("STELLWERK_MODEL_TOKEN", secret)
        .env("PI_API_KEY", secret)
        .output()
        .expect("run doctor");
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        stdout(&out),
        stderr(&out)
    );
    assert!(!stdout(&out).contains(secret));
    assert!(!stderr(&out).contains(secret));
}
