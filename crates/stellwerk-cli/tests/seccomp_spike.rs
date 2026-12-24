//! D-02: pass a prebuilt seccomp filter to the existing `bwrap` sandbox through an
//! inherited FD, without `unsafe`, `libc`, `nix`, a syscall crate, or argv bytes.
//!
//! The only safe FD Rust `std` can hand to a child is fd 0: open the prebuilt filter
//! file and set it as stdin. `bwrap --seccomp 0` reads the filter to EOF before it
//! execs the tool. This is a spike: production `Sandbox` does not install seccomp.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use stellwerk_task::m5::sandbox_bwrap::Sandbox;

const WINDOW: Duration = Duration::from_secs(30);
const BUDGET: Duration = Duration::from_secs(10);
const TOUCH: [&str; 2] = ["/usr/bin/touch", "/bin/touch"];

/// Prebuilt `struct sock_filter` array: `ret ERRNO(EPERM)` for execve on the native
/// architecture, `ret ALLOW` for every other syscall and for the wrong architecture.
#[cfg(target_arch = "x86_64")]
const DENY_EXECVE: &[u8] = &[
    0x20, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, // ld arch
    0x15, 0x00, 0x01, 0x00, 0x3e, 0x00, 0x00, 0xc0, // jeq AUDIT_ARCH_X86_64
    0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, // ret KILL_PROCESS (wrong arch)
    0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // ld nr
    0x15, 0x00, 0x00, 0x01, 0x3b, 0x00, 0x00, 0x00, // jeq 59 (execve)
    0x06, 0x00, 0x00, 0x00, 0x01, 0x00, 0x05, 0x00, // ret ERRNO | EPERM
    0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x7f, // ret ALLOW
];

/// Same program for aarch64: `AUDIT_ARCH_AARCH64`, `__NR_execve = 221`.
#[cfg(target_arch = "aarch64")]
const DENY_EXECVE: &[u8] = &[
    0x20, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00, 0x00, 0x15, 0x00, 0x01, 0x00, 0xb7, 0x00, 0x00, 0xc0,
    0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x80, 0x20, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x15, 0x00, 0x00, 0x01, 0xdd, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x01, 0x00, 0x05, 0x00,
    0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x7f,
];

/// One instruction: `ret ALLOW`.
const ALLOW_ALL: &[u8] = &[0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0x7f];

fn in_system(names: &[&str]) -> PathBuf {
    names
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .unwrap_or_else(|| panic!("none of {names:?} exists"))
}

fn str_of(path: &Path) -> &str {
    path.to_str().expect("temp-dir path is UTF-8")
}

struct Fixture {
    root: PathBuf,
    filter: PathBuf,
    sandbox: Sandbox,
}

impl Fixture {
    fn new(tag: &str, filter: &[u8]) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after unix epoch")
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("sw-seccomp-{tag}-{}-{nanos}", std::process::id()));
        let work = root.join("work");
        let tmp = root.join("tmp");
        fs::create_dir_all(&work).expect("fixture work dir");
        fs::create_dir_all(&tmp).expect("fixture tmp dir");
        let filter_path = root.join("filter.bpf");
        fs::write(&filter_path, filter).expect("write prebuilt filter");
        let read_only = ["/usr", "/bin", "/lib64", "/etc"]
            .iter()
            .map(PathBuf::from)
            .filter(|path| path.is_dir())
            .collect();
        let sandbox = Sandbox {
            work,
            tmp,
            read_only,
            window: WINDOW,
        };
        Self {
            root,
            filter: filter_path,
            sandbox,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Build the normal sandbox command, then insert `--seccomp 0` before `--`. The
/// prebuilt filter arrives as inherited fd 0 through `stdin`; no filter bytes or
/// filter path appear in argv.
fn with_seccomp_fd(sandbox: &Sandbox, program: &Path, args: &[&str], filter: &Path) -> Command {
    let base = sandbox
        .command(&sandbox.work, program, args, BUDGET)
        .expect("fixture is inside the sandbox");
    let mut argv: Vec<OsString> = base.get_args().map(OsStr::to_os_string).collect();
    let separator = argv
        .iter()
        .position(|arg| arg == "--")
        .expect("sandbox argv has `--`");
    argv.splice(
        separator..separator,
        [OsString::from("--seccomp"), OsString::from("0")],
    );
    let fd = File::open(filter).expect("prebuilt filter opens");
    let mut command = Command::new(base.get_program());
    command
        .args(&argv)
        .env("LC_ALL", "C")
        .stdin(Stdio::from(fd));
    command
}

#[test]
fn an_inherited_fd_delivers_an_allow_all_filter_and_runs_the_tool() {
    let fixture = Fixture::new("allow", ALLOW_ALL);
    let touch = in_system(&TOUCH);
    let marker = fixture.sandbox.work.join("marker");

    let out = with_seccomp_fd(
        &fixture.sandbox,
        &touch,
        &[str_of(&marker)],
        &fixture.filter,
    )
    .output()
    .expect("bwrap runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(marker.is_file(), "tool did not run: {stderr}");
}

#[test]
fn an_inherited_fd_delivers_execve_denial_and_the_tool_never_runs() {
    let fixture = Fixture::new("deny", DENY_EXECVE);
    let touch = in_system(&TOUCH);
    let marker = fixture.sandbox.work.join("marker");

    let out = with_seccomp_fd(
        &fixture.sandbox,
        &touch,
        &[str_of(&marker)],
        &fixture.filter,
    )
    .output()
    .expect("bwrap runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("Operation not permitted"), "{stderr}");
    assert!(
        !marker.exists(),
        "execve denial did not stop the tool: {stderr}"
    );
}

#[test]
fn a_filter_path_in_argv_is_rejected_and_does_not_run_the_tool() {
    let fixture = Fixture::new("argv", ALLOW_ALL);
    let touch = in_system(&TOUCH);
    let marker = fixture.sandbox.work.join("marker");
    let base = fixture
        .sandbox
        .command(&fixture.sandbox.work, &touch, &[str_of(&marker)], BUDGET)
        .expect("fixture is inside the sandbox");
    let mut argv: Vec<OsString> = base.get_args().map(OsStr::to_os_string).collect();
    let separator = argv
        .iter()
        .position(|arg| arg == "--")
        .expect("sandbox argv has `--`");
    argv.splice(
        separator..separator,
        [
            OsString::from("--seccomp"),
            fixture.filter.clone().into_os_string(),
        ],
    );

    let out = Command::new("bwrap")
        .args(&argv)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .expect("bwrap runs");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    assert!(stderr.contains("Invalid fd"), "{stderr}");
    assert!(!marker.exists(), "argv filter path ran the tool: {stderr}");
}
