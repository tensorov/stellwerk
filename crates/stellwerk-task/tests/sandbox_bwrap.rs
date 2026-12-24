//! M5/packet-07a–07c specification: sandbox `bwrap` and its boundaries.
//!
//! Does not check code, but kernel: command inside writes, command with external path gets refusal
//! FROM KERNEL, path for writing outside is rejected BEFORE the process starts — and about the process not
//! There was, says the absence of a marker that he would create. Absence `bwrap` — fall,
//! not a gate: without a drive, the boundaries are not checked.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use stellwerk_task::m5::sandbox_bwrap::{
    allowlisted_environment, default_system_read_only_paths, system_read_only_paths, Sandbox,
    SandboxError, DYNAMIC_ETC_READ_ONLY, SAFE_ENV_NAMES, SHARED_BWRAP_FLAGS,
};

/// The sandbox window is larger than the budget: otherwise, "window is over" and "budget is over" would be one and the same word for the same thing.
/// One session's budget: we wait for a specific command.
const WINDOW: Duration = Duration::from_secs(60);
/// One session's budget: we wait for a specific command.
const BUDGET: Duration = Duration::from_secs(30);
/// The author and his system aliases: the path outside the sandbox will not run at all.
const TOUCH: [&str; 2] = ["/usr/bin/touch", "/bin/touch"];

/// System catalogs — only for reading. The list of DAN, not guessed: `--ro-bind` on
/// The absent source `bwrap` It considers it an error, and what directories exist is a property.
/// The machines, not the sandbox contract.
fn system_dirs() -> Vec<PathBuf> {
    default_system_read_only_paths()
        .into_iter()
        .filter(|p| p.exists())
        .collect()
}

/// The program is taken from system directories: `/usr/bin/…` and `/bin/…` — the same.
/// Outside the sandbox, it will not run at all, and a silent `None` would mean “to check there is nothing to check.”
fn in_system(names: &[&str]) -> PathBuf {
    let mut candidates = names.iter().map(|p| PathBuf::from(*p));
    let found = candidates.find(|p| p.is_file());
    found.unwrap_or_else(|| panic!("There is no one of them. {names:?}"))
}

/// Path from `Path` into a separate column, and `&str`: fixtures lie in `temp_dir`, the name of the process gives.
fn str_of(path: &Path) -> &str {
    path.to_str().expect("The path from temp_dir is valid")
}

/// Convert `OsString` to a string: read directly from the vector, not through `Debug` quotes.
fn as_text(arg: &std::ffi::OsString) -> String {
    arg.to_string_lossy().into_owned()
}

/// Fixture directory for the current process: use the tag name to avoid
/// dividing one working copy by different test runs.
fn fixture_root(tag: &str) -> PathBuf {
    let named = format!("sw-p07-{tag}-{}", std::process::id());
    std::env::temp_dir().join(named)
}

/// Sandbox is built from the root fixture: read-only system directories, writeable ones.
/// The creating one, not the constructor: listing the sandbox cannot be done by creating directories,
/// otherwise it would be necessary to write to disk to know who is alive.
fn sandbox_at(root: &Path) -> Sandbox {
    Sandbox {
        work: root.join("work"),
        tmp: root.join("tmp"),
        read_only: system_dirs(),
        window: WINDOW,
    }
}

/// p. 1 / P4.1: The `/etc` directory is completely mounted, only the minimal files from glibc are visible.
/// Check the kernel: Inside the namespace `/etc/shadow`, `/etc/hostname`, and `/etc/hosts` are missing.
#[test]
fn etc_is_not_mounted_wholesale_and_sensitive_host_files_are_absent() {
    let root = fixture_root("etc");
    let (work, tmp) = (root.join("work"), root.join("tmp"));
    fs::create_dir_all(&work).expect("A working copy is created.");
    fs::create_dir_all(&tmp).expect("A temporary directory is created.");
    let read_only = default_system_read_only_paths();
    assert!(
        read_only.iter().all(|p| p != Path::new("/etc")),
        "/etc should not be in the allowlist: {read_only:?}"
    );
    assert!(
        read_only
            .iter()
            .filter(|p| p.starts_with("/etc"))
            .all(|p| DYNAMIC_ETC_READ_ONLY
                .iter()
                .any(|allowed| p == Path::new(allowed))),
        "Only minimal files from glibc are allowed in /etc: {read_only:?}"
    );
    let musl_read_only = system_read_only_paths(true);
    assert!(
        musl_read_only.iter().all(|p| !p.starts_with("/etc")),
        "The musl build does not mount /etc: {musl_read_only:?}"
    );

    let sandbox = Sandbox {
        work: work.clone(),
        tmp,
        read_only,
        window: WINDOW,
    };
    let script = "test ! -e /etc/shadow && test ! -e /etc/hostname && test ! -e /etc/hosts";
    let mut cmd = sandbox
        .command(&work, &in_system(&["/bin/sh"]), &["-c", script], BUDGET)
        .expect("The sandbox command is permitted.");
    let out = cmd.output().expect("`bwrap`");
    assert!(
        out.status.success(),
        "sensitive /etc files must be absent: status={:?} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The `bwrap` mounts the path, but the Landlock helper must reject `$HOME/.ssh`.
/// Control on the host reads the file, so the refusal was indeed from Landlock, not the lack of the file.
#[test]
fn landlock_denies_a_mounted_ssh_path_that_bwrap_would_allow() {
    let root = fixture_root("landlock-ssh");
    let (work, tmp) = (root.join("work"), root.join("tmp"));
    let ssh = root.join("home").join(".ssh");
    fs::create_dir_all(&ssh).expect("The .ssh directory is created.");
    fs::create_dir_all(&work).expect("A working copy is created.");
    fs::create_dir_all(&tmp).expect("A temporary directory is created.");
    let secret = ssh.join("id_test");
    fs::write(&secret, "private").expect("The secret is stored.");
    let mut read_only = default_system_read_only_paths();
    read_only.push(ssh);

    let sandbox = Sandbox {
        work: work.clone(),
        tmp,
        read_only,
        window: WINDOW,
    };
    let cat = in_system(&["/usr/bin/cat", "/bin/cat"]);
    let out = sandbox
        .command(&work, &cat, &[str_of(&secret)], BUDGET)
        .expect("Permission granted.")
        .output()
        .expect("`bwrap`");
    assert!(
        !out.status.success(),
        "Landlock did not close .ssh: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("Permission denied"),
        "The Landlock should deny the request: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(secret.is_file(), "The host file should not disappear.");
}

/// P4.5: even if the policy requested mounting `/etc` The entire process is ended-to-end.
/// It only allows minimal glibc files. `hostname` It remains outside the Landlock.
#[test]
fn landlock_denies_etc_even_when_a_sandbox_read_only_policy_mounts_it() {
    let root = fixture_root("landlock-etc");
    let (work, tmp) = (root.join("work"), root.join("tmp"));
    fs::create_dir_all(&work).expect("A working copy is created.");
    fs::create_dir_all(&tmp).expect("A temporary directory is created.");
    let mut read_only: Vec<PathBuf> = system_read_only_paths(true)
        .into_iter()
        .filter(|path| path.exists())
        .collect();
    read_only.push(PathBuf::from("/etc"));

    let sandbox = Sandbox {
        work: work.clone(),
        tmp,
        read_only,
        window: WINDOW,
    };
    let cat = in_system(&["/usr/bin/cat", "/bin/cat"]);
    let allowed = sandbox
        .command(&work, &cat, &["/etc/passwd"], BUDGET)
        .expect("Permission granted.")
        .output()
        .expect("`bwrap`");
    assert!(
        allowed.status.success(),
        "The minimum glibc file /etc/passwd should be accessible: {}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    let denied = sandbox
        .command(&work, &cat, &["/etc/hostname"], BUDGET)
        .expect("Permission granted.")
        .output()
        .expect("`bwrap`");
    assert!(!denied.status.success(), "Landlock allowed /etc/hostname:");
    assert!(
        String::from_utf8_lossy(&denied.stderr).contains("Permission denied"),
        "The Landlock should deny the request: {}",
        String::from_utf8_lossy(&denied.stderr)
    );
}

/// P4.2: The environment is cleared to an explicit allowlist, and host secrets do not inherit.
#[test]
fn environment_is_cleared_and_only_safe_allowlist_names_cross_into_the_sandbox() {
    let given: Vec<(std::ffi::OsString, std::ffi::OsString)> = [
        ("PATH", "/usr/bin:/bin"),
        ("LANG", "C.UTF-8"),
        ("TERM", "xterm-256color"),
        ("HOME", "/home/example"),
        ("TMPDIR", "/tmp/host"),
        ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ("GITHUB_TOKEN", "ghp-secret"),
        ("AWS_SECRET_ACCESS_KEY", "secret"),
        ("STELLWERK_MODEL_TOKEN", "secret"),
    ]
    .into_iter()
    .map(|(key, value)| (key.into(), value.into()))
    .collect();
    let kept = allowlisted_environment(given);
    let names: Vec<String> = kept
        .iter()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        names,
        ["PATH", "LANG", "TERM", "HOME", "TMPDIR", "XDG_RUNTIME_DIR"]
    );

    let root = fixture_root("env-allow");
    let (work, tmp) = (root.join("work"), root.join("tmp"));
    fs::create_dir_all(&work).expect("A working copy is created.");
    fs::create_dir_all(&tmp).expect("A temporary directory is created.");
    let sandbox = Sandbox {
        work: work.clone(),
        tmp: tmp.clone(),
        read_only: default_system_read_only_paths(),
        window: WINDOW,
    };
    let env_program = in_system(&["/usr/bin/env", "/bin/env"]);
    let mut cmd = sandbox
        .command(&work, &env_program, &[], BUDGET)
        .expect("Permission granted.");
    let out = cmd.output().expect("`bwrap`");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    for line in stdout.lines() {
        let key = line.split_once('=').map_or(line, |(key, _)| key);
        assert!(
            key == "PWD" || SAFE_ENV_NAMES.contains(&key),
            "An unpermitted variable failed in the sandbox: {line:?}"
        );
    }
    assert!(
        stdout
            .lines()
            .any(|line| line == format!("TMPDIR={}", tmp.display())),
        "TMPDIR should point to the sandbox directory: {stdout}"
    );
    for secret in [
        "GITHUB_TOKEN",
        "AWS_SECRET_ACCESS_KEY",
        "STELLWERK_MODEL_TOKEN",
    ] {
        assert!(!stdout.contains(secret), "secret tunnel: {stdout}");
    }
}

/// p. 1 and forbidden: the vector is a list, with each bind pointing to the same path. `--unshare-net`, with each bind pointing to the same path,
/// exactly with two writable directories, and without arguments that exit the sandbox.
#[test]
fn the_argument_vector_has_no_network_and_writes_only_its_own_directories() {
    let root = fixture_root("argv");
    let sandbox = sandbox_at(&root);
    let program = in_system(&["/usr/bin/true", "/bin/true"]);
    let built = sandbox.argv(&program, &["arg"]);
    let argv: Vec<String> = built.iter().map(as_text).collect();
    let dump = format!("{argv:?}");

    // There are no networks here; beyond that, "no network" cannot be expressed.
    assert!(argv.contains(&"--unshare-net".to_owned()), "{dump}");
    for flag in SHARED_BWRAP_FLAGS {
        assert!(
            argv.contains(&(*flag).to_owned()),
            "general flag: {flag:?} lost: {dump}"
        );
    }
    assert!(
        argv.windows(2)
            .any(|w| w[0] == "--cap-drop" && w[1] == "ALL"),
        "{dump}"
    );
    let count_of = |flag: &str| argv.iter().filter(|a| *a == flag).count();
    assert_eq!(count_of("--ro-bind"), system_dirs().len(), "{dump}");
    assert_eq!(count_of("--bind"), 2, "{dump}");
    // SRC == DEST for each bind: without the destination address. `bwrap` It eats the next flag.
    for at in 0..argv.len().saturating_sub(2) {
        let flag = argv[at].as_str();
        if flag == "--bind" || flag == "--ro-bind" {
            assert_eq!(argv[at + 1], argv[at + 2], "{dump}");
        }
    }
    assert!(argv.iter().all(|a| !a.contains("..")), "{dump}");
    // Only their own directories are written: bind outside would send a chunk of host FS.
    for target in [str_of(&sandbox.work), str_of(&sandbox.tmp)] {
        let mut writable = argv.windows(3).filter(|w| w[0] == "--bind");
        assert!(writable.any(|w| w[1] == target), "{target}: {dump}");
        assert!(Path::new(target).starts_with(&root), "{dump}");
    }
}

/// P4.3: the kernel actually sees NoNewPrivs=1 and zero capabilities; it's not just the text in argv.
#[test]
fn kernel_enforces_no_new_privileges_and_zero_capabilities_inside_the_sandbox() {
    let root = fixture_root("privs");
    let (work, tmp) = (root.join("work"), root.join("tmp"));
    fs::create_dir_all(&work).expect("A working copy is created.");
    fs::create_dir_all(&tmp).expect("A temporary directory is created.");
    let sandbox = Sandbox {
        work: work.clone(),
        tmp,
        read_only: default_system_read_only_paths(),
        window: WINDOW,
    };
    let shell = in_system(&["/bin/sh"]);
    let mut cmd = sandbox
        .command(
            &work,
            &shell,
            &[
                "-c",
                "grep -E '^(NoNewPrivs|CapEff|CapPrm|CapBnd):' /proc/self/status",
            ],
            BUDGET,
        )
        .expect("Permission granted.");
    let out = cmd.output().expect("`bwrap`");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let value = |name: &str| {
        stdout
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map(str::trim)
    };
    assert_eq!(value("NoNewPrivs:"), Some("1"), "{stdout}");
    for cap in ["CapEff:", "CapPrm:", "CapBnd:"] {
        assert_eq!(value(cap), Some("0000000000000000"), "{cap}: {stdout}");
    }
}

/// 2nd and 6th: REJECTED BEFORE RUN. `nested/` on the host does not exist and does not interfere — check
/// lexicographical, not "by existence"; the culprit is named AFTER normalization `..`.
#[test]
fn a_write_path_that_escapes_after_dot_dot_is_refused_before_the_process_starts() {
    let root = fixture_root("preflight");
    let sandbox = sandbox_at(&root);
    let work = sandbox.work.clone();
    let touch = in_system(&TOUCH);
    let escapes = [
        work.join("../outside.txt"),
        work.join("nested/../../outside.txt"),
    ];
    for escape in &escapes {
        let marker = work.join("marker");
        let args = [str_of(&marker)];
        match sandbox.command(escape, &touch, &args, BUDGET) {
            // Normalized path, not substituted on input.
            Err(SandboxError::Outside { path, .. }) => {
                assert_eq!(path, root.join("outside.txt"))
            }
            other => panic!("outside path — refusal, not a run {other:?}"),
        }
        // Marker would create a process that didn't exist: refusal came before `spawn`.
        assert!(!marker.exists());
        assert!(!root.join("outside.txt").exists());
    }
    // `..` the root sandbox: it can't go any further, and the exit is still denied.
    let far = work.join("..").join("..").join("stray");
    let refused = sandbox.command(&far, &touch, &[], BUDGET);
    assert!(matches!(refused, Err(SandboxError::Outside { .. })));
}

/// p. 4: the sandbox window and execution budget are different times. The window ends — the next run can't start and the budget is exhausted, the group is killed and partial data is lost.
/// (This
/// , and the sandbox doesn't replace it). `EngineError::TimedOut`It's named and window, and budget: "doesn't fit" doesn't mean "the process died".
#[test]
fn an_execution_budget_that_does_not_fit_the_window_is_refused_and_loses_nothing() {
    let root = fixture_root("window");
    let tight = Sandbox {
        window: Duration::ZERO,
        ..sandbox_at(&root)
    };
    let marker = tight.work.join("marker");
    let args = [str_of(&marker)];
    let refused = tight.command(&tight.work, &in_system(&TOUCH), &args, BUDGET);
    match refused {
        // It's named and window, and budget: "doesn't fit" doesn't mean "the process died".
        Err(SandboxError::Unfit { window, budget }) => {
            assert_eq!((window, budget), (Duration::ZERO, BUDGET))
        }
        other => panic!("budget not in window — refusal, not a run {other:?}"),
    }
    assert!(!marker.exists());
}

/// The real run: `bwrap` the absence of which should lead to a test failure, not to a crash.
/// Declare the boundaries as end-to-end accepted.
fn launch(sandbox: &Sandbox, write: &Path, args: &[&str]) -> Output {
    let cmd = sandbox.command(write, &in_system(&TOUCH), args, BUDGET);
    let mut cmd = cmd.expect("The run is permitted.");
    cmd.output().expect("no engine — no and verified boundary")
}

/// The sandbox and its fixtures are next to each other, but separately: a working copy, a directory of temporary files, and
/// The external goal, lying outside their root. It would be created as a parent under the root.
/// Gate binding, and its unattainability would prove nothing.
struct Fixture {
    root: PathBuf,
    work: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let root = fixture_root(tag);
        let out_dir = fixture_root(&format!("{tag}-outside"));
        let (work, tmp) = (root.join("work"), root.join("tmp"));
        fs::create_dir_all(&work).expect("A working copy is created.");
        fs::create_dir_all(&tmp).expect("A temporary directory is created.");
        fs::create_dir_all(&out_dir).expect("external fixture catalog created");
        fs::write(work.join("state.txt"), "export").expect("export recorded");
        Self {
            root,
            work,
            outside: out_dir.join("fixture.txt"),
        }
    }

    fn sandbox(&self) -> Sandbox {
        sandbox_at(&self.root)
    }
}

/// 1. The command inside the working copy is written, and the written is read after the run.
#[test]
fn a_command_inside_the_working_copy_writes_what_it_was_allowed_to_write() {
    let f = Fixture::new("inside");
    let out = launch(&f.sandbox(), &f.work, &["written.txt"]);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(f.work.join("written.txt").is_file());
}

/// 6. The isolation is proved by the kernel, not our validator. Control without a sandbox must fail.
/// 4. It must fail to work — otherwise, the fixture could have given a refusal; in the sandbox, the same test must fail.
/// 5. It must fail, and on the host, nothing will appear.
#[test]
fn a_sandboxed_process_is_denied_by_the_kernel_where_a_plain_process_is_not() {
    let f = Fixture::new("kernel");
    let touch = in_system(&TOUCH);
    let plain = Command::new(&touch).arg(&f.outside).output();
    let plain = plain.expect("start control starts");
    // Without a sandbox, the external path is accessible — otherwise, the fixture would have returned a refusal.
    assert!(plain.status.success(), "{plain:?}");
    let gone = fs::remove_file(&f.outside);
    gone.expect("The fixture has been removed, otherwise it would be impossible to distinguish between \"already there\" and failure.");

    let args = [str_of(&f.outside)];
    let cmd = f.sandbox().command(&f.work, &touch, &args, BUDGET);
    let out = cmd.expect("Permission granted.").output().expect("`bwrap`");
    // Refusal FROM THE KERNEL: paths are not in the namespace, not from "our validator said no".
    assert!(!out.status.success(), "{out:?}");
    assert!(!f.outside.exists());
}

/// There is no history or repository files inside. `.git` It is rejected.
/// "Empty directory" `.git`Yes or no `.git`They are different things.
#[test]
fn a_working_copy_holds_neither_history_nor_repository_files() {
    let f = Fixture::new("history");
    let out = launch(&f.sandbox(), &f.work, &["written.txt"]);
    assert!(out.status.success());

    let dir = fs::read_dir(&f.work).expect("The working copy is read.");
    let mut names: Vec<String> = dir
        .map(|e| {
            e.expect("The record is read.")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names, ["state.txt", "written.txt"]);
    assert!(!f.work.join(".git").exists());
    assert!(!f.work.join("Cargo.toml").exists());

    let cloner = Fixture::new("cloner");
    fs::create_dir_all(cloner.work.join(".git")).expect("A clone is created.");
    let cloned = cloner
        .sandbox()
        .command(&cloner.work, &in_system(&TOUCH), &[], BUDGET);
    match cloned {
        // The culprit is inside. `.git` This is a clone, not a state export.
        Err(SandboxError::History { path }) => assert!(path.ends_with(".git"), "{path:?}"),
        other => panic!("`.git` Inside — a clone, not a real file. {other:?}"),
    }
}

/// A symlink inside a working copy should not output the path beyond its canonical root.
/// Double pointers are allowed through the FS the same way as single pointers.
#[test]
fn a_symlink_escape_is_refused_before_launch() {
    let f = Fixture::new("symlink-escape");
    fs::write(&f.outside, "outside").expect("An external file.");
    let link = f.work.join("escape");
    std::os::unix::fs::symlink(&f.outside, &link).expect("A link has been created.");
    let refused = f.sandbox().command(&link, &in_system(&TOUCH), &[], BUDGET);
    match refused {
        Err(SandboxError::Outside { path, .. }) => assert_eq!(path, f.outside),
        other => panic!("A link outside — a refusal Outside, not. {other:?}"),
    }

    // The second hop inside the working copy does not reach the authorized end.
    let first = f.work.join("escape-first");
    let second = f.work.join("escape-second");
    std::os::unix::fs::symlink(&f.outside, &second).expect("A second link has been created.");
    std::os::unix::fs::symlink("escape-second", &first).expect("The first link has been created.");
    let refused = f.sandbox().command(&first, &in_system(&TOUCH), &[], BUDGET);
    match refused {
        Err(SandboxError::Outside { path, .. }) => assert_eq!(path, f.outside),
        other => panic!("A double link outside — a refusal Outside, not. {other:?}"),
    }
    assert!(f.outside.exists());
}

/// P4.4: The tail of an inexistent symlink under a directory is allowed to proceed to the check without verification.
/// Records in the existing and new paths through such a symlink are equally rejected.
#[test]
fn a_missing_path_under_a_symlinked_directory_cannot_escape() {
    let f = Fixture::new("symlink-dir");
    let outside_dir = f
        .outside
        .parent()
        .expect("External directory")
        .to_path_buf();
    let link = f.work.join("outside-dir");
    std::os::unix::fs::symlink(&outside_dir, &link).expect("A link has been created.");
    fs::write(&f.outside, "outside").expect("An external file.");
    let existing = link.join("fixture.txt");
    let refused = f
        .sandbox()
        .command(&existing, &in_system(&TOUCH), &[], BUDGET);
    match refused {
        Err(SandboxError::Outside { path, .. }) => assert_eq!(path, f.outside),
        other => panic!("Symlink outside is refused, not {other:?}"),
    }
    let missing = link.join("new-file.txt");
    let refused = f
        .sandbox()
        .command(&missing, &in_system(&TOUCH), &[], BUDGET);
    assert!(matches!(refused, Err(SandboxError::Outside { .. })));
    assert!(!outside_dir.join("new-file.txt").exists());
}

/// proc-link — similar exit from the tree as a regular link.
#[test]
fn a_proc_self_link_is_refused() {
    let f = Fixture::new("proc-link");
    for (name, target) in [
        ("proc-root", "/proc/self/root"),
        ("proc-fd", "/proc/self/fd"),
    ] {
        let link = f.work.join(name);
        std::os::unix::fs::symlink(target, &link).expect("A link has been created.");
        let refused = f.sandbox().command(&link, &in_system(&TOUCH), &[], BUDGET);
        assert!(
            matches!(refused, Err(SandboxError::Outside { .. })),
            "{target}: {refused:?}"
        );
    }
}

/// Hard link separates inode with name outside the copy and thus is rejected.
#[test]
fn a_hardlink_to_an_outside_file_is_refused() {
    let f = Fixture::new("hardlink-escape");
    fs::write(&f.outside, "outside").expect("An external file.");
    let link = f.work.join("shared-inode");
    fs::hard_link(&f.outside, &link).expect("Hardlink created");
    let refused = f.sandbox().command(&link, &in_system(&TOUCH), &[], BUDGET);
    match refused {
        Err(SandboxError::Hardlink { path }) => assert_eq!(path, link),
        other => panic!("Hardlink is refused, not {other:?}"),
    }
}

/// Root of the sandbox cannot be a symlink.
#[test]
fn a_symlinked_work_root_is_refused() {
    let f = Fixture::new("root-link");
    let real = f.root.join("real-work");
    fs::create_dir_all(&real).expect("Real root");
    let link = f.root.join("work-link");
    std::os::unix::fs::symlink(&real, &link).expect("Root link");
    let sandbox = Sandbox {
        work: link.clone(),
        tmp: f.root.join("tmp"),
        read_only: system_dirs(),
        window: WINDOW,
    };
    let refused = sandbox.command(&link, &in_system(&TOUCH), &[], BUDGET);
    assert!(matches!(refused, Err(SandboxError::Outside { .. })));
}
