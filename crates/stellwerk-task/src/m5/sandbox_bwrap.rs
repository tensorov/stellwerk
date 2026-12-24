//! # Sandbox `bwrap`: boundaries are checked before the run, isolation is provided by the kernel
//!
//! We do not invent our own isolation: `bwrap` raises the user namespace and mounts the root
//! from scratch, so root is not needed — it's a client machine, and 'granting rights' there is impossible in
//! principle. The boundary check lives here and before the run: when the process has already printed
//! the first line, the outside record was made, and a 'fact-based' refusal does not protect anything.
//!
//! Module COLLECTS and REJECTS, and launches the engine (`EngineAdapter::session`): sandbox
//! you don't need to know how exactly processes are killed, otherwise the execution timeout
//! would appear here second. The configuration of the target is completely given by the caller: environment variable
//! would make the same launch different in different terminals.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use thiserror::Error;

use crate::m5::sandbox_landlock::{HELPER_INSIDE_PATH, HELPER_MODE};

/// System directories mounted read-only into every sandbox. `/etc` is deliberately
/// absent: only the minimal dynamically-linked-runtime files below may be added.
pub const SYSTEM_READ_ONLY_DIRS: &[&str] = &["/usr", "/bin", "/lib", "/lib64"];

/// Environment variables that may cross from the host into a sandboxed command. Everything
/// else is cleared. Secrets are not named here and therefore cannot leak when the host
/// environment changes later.
pub const SAFE_ENV_NAMES: &[&str] = &["PATH", "LANG", "TERM", "HOME", "TMPDIR", "XDG_RUNTIME_DIR"];

/// Filter an environment snapshot down to the explicit allowlist. Kept separate from
/// `std::env::vars_os()` so policy is testable without mutating the test process.
pub fn allowlisted_environment(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    vars.into_iter()
        .filter(|(key, _)| {
            SAFE_ENV_NAMES
                .iter()
                .any(|allowed| key.as_os_str() == OsStr::new(allowed))
        })
        .collect()
}

/// The safe host allowlist as owned `(name, value)` pairs for explicit worker
/// environments. Non-UTF-8 entries are omitted rather than lossily rewritten:
/// inventing a different PATH or HOME would be worse than not inheriting it.
pub fn explicit_allowlisted_environment() -> Vec<(String, String)> {
    allowlisted_environment(std::env::vars_os())
        .into_iter()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect()
}

/// Clear the child environment and restore only the safe host allowlist.
pub fn clear_environment_to_allowlist(command: &mut Command) {
    command.env_clear();
    for (key, value) in allowlisted_environment(std::env::vars_os()) {
        command.env(key, value);
    }
}

/// Flags shared by every `bwrap` invocation in production. The list is centralized so a
/// security-critical flag cannot be present in one sandbox and missing in another. bubblewrap
/// 0.13 has no `--no-new-privs` option; it sets `PR_SET_NO_NEW_PRIVS` itself, and the sandbox
/// test asserts `NoNewPrivs: 1` from `/proc/self/status`. `--cap-drop ALL` makes the
/// capability policy explicit rather than relying on bubblewrap defaults.
pub const SHARED_BWRAP_FLAGS: &[&str] = &[
    "--unshare-user",
    "--unshare-pid",
    "--unshare-ipc",
    "--unshare-uts",
    "--unshare-net",
    "--die-with-parent",
    "--new-session",
    "--cap-drop",
    "ALL",
    "--proc",
    "/proc",
    "--dev",
    "/dev",
];

/// Build the common prefix of every `bwrap` argv. Callers only add their mounts, cwd and
/// trailing program arguments, never namespace or privilege flags of their own.
pub fn bwrap_base_args() -> Vec<OsString> {
    SHARED_BWRAP_FLAGS.iter().map(OsString::from).collect()
}

/// Append one bind mount with the same source and destination path.
pub fn bind_same(argv: &mut Vec<OsString>, flag: &str, path: &Path) {
    argv.push(flag.into());
    argv.push(path.into());
    argv.push(path.into());
}

/// The only `/etc` entries a dynamically linked runtime might need. A musl build gets
/// none of them. These are individual paths, never the `/etc` directory, so files like
/// `/etc/shadow` and `/etc/hostname` stay outside the sandbox namespace.
pub const DYNAMIC_ETC_READ_ONLY: &[&str] =
    &["/etc/ld.so.cache", "/etc/alternatives", "/etc/passwd"];

/// Build the read-only system allowlist. `musl` is explicit so the policy is testable
/// without cross-compiling; production passes `cfg!(target_env = "musl")`.
pub fn system_read_only_paths(musl: bool) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = SYSTEM_READ_ONLY_DIRS.iter().map(PathBuf::from).collect();
    if !musl {
        for candidate in DYNAMIC_ETC_READ_ONLY {
            let path = PathBuf::from(candidate);
            if path.exists() {
                paths.push(path);
            }
        }
    }
    paths
}

/// Production system read-only policy for the current target environment.
pub fn default_system_read_only_paths() -> Vec<PathBuf> {
    system_read_only_paths(cfg!(target_env = "musl"))
}

/// Sandbox refusal, and all three options — BEFORE launch. "Did not pass the check," "this is a clone" and
/// «budget does not fit in the window» has nothing to do with «engine did not rise»: fixed
/// They are different, and the silent merge would have turned «no data» into a refusal.
#[derive(Debug, Error)]
pub enum SandboxError {
    /// The path went out of the working copy after normalization `..`.
    #[error("`{path}` leaves the working copy `{root}`: refused before launch")]
    Outside { root: PathBuf, path: PathBuf },
    /// `.git` Physically inside: a copy with history is a clone, not a state export.
    #[error("`{path}` sits inside the working copy: history is not a state export")]
    History { path: PathBuf },
    /// Execution budget does not fit in the sandbox window: the command is deliberately survived
    /// The sandbox, and it would have to be killed already with the loss of partial data.
    #[error("execution budget {budget:?} does not fit the sandbox window {window:?}: refused before launch")]
    Unfit { window: Duration, budget: Duration },
    /// The socket lies in the writable tree: the bind of the working copy/temporary directory would have blocked it,
    /// and the agent would have had time to replace the file between checking and mounting.
    #[error("socket `{path}` lies inside a writable directory: refused before launch")]
    SocketInside { path: PathBuf },
    /// The socket is missing: absence of a channel is a separate state, not a permission.
    #[error("socket `{path}` does not exist: refused before launch")]
    SocketMissing { path: PathBuf },
    /// The path exists, but it is not a Unix socket (symbolic link also goes here): replacement would give a foreign channel.
    #[error("`{path}` is not a unix socket: refused before launch")]
    SocketNotSocket { path: PathBuf },
    /// Socket metadata is not readable: 'not viewed' — not 'allowed'.
    #[error("socket `{path}` cannot be inspected: {source}")]
    SocketUnreadable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// File is a hard link: inside the working copy, it shares the inode with the name outside.
    #[error("`{path}` is a hard link: refused before launch")]
    Hardlink { path: PathBuf },
    /// Path cannot be resolved before launch: absence of response — this is a refusal.
    #[error("`{path}` cannot be resolved for sandbox policy: {source}")]
    Unresolved {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    /// Helper Landlock not found or not executable: launch without restriction — this is not a launch.
    #[error("landlock helper `{path}` is not an executable file: refused before launch")]
    HelperMissing { path: PathBuf },
    /// Failed to determine the path of the current binary for the helper.
    #[error("landlock helper lookup failed: {source}")]
    HelperLookup {
        #[source]
        source: std::io::Error,
    },
}

/// Sandbox entirely in the hands of the caller: root of the working copy, separate temporary directory
/// file, system directories for reading and life window. None of the environment variables here
/// reads: the same run must produce the same result.
#[derive(Debug, Clone)]
pub struct Sandbox {
    /// The only directory where the command writes.
    pub work: PathBuf,
    /// Separate from the working copy: shared `/tmp` The race between two sandboxes — this is a race for one file.
    pub tmp: PathBuf,
    /// System catalogs, read-only: agent reads config and does not rewrite it.
    pub read_only: Vec<PathBuf>,
    /// Sandwich window: upper boundary for the entire session. No budget for execution.
    pub window: Duration,
}

impl Sandbox {
    /// Argument vector `bwrap` — list, not a string: shell string cannot prove it
    /// absence of interpretation, nor pass path with space. `--unshare-net` — the only one
    /// place where "no networks" is expressed; other flags - about namespace's and about the fact that run
    /// does not care about the sandbox.
    pub fn argv(&self, program: &Path, args: &[&str]) -> Vec<OsString> {
        self.argv_with_socket(program, args, None)
    }

    /// The same vector, plus one `--ro-bind` on the host's Unix socket. The socket is mounted
    /// Writable to the directories and only readable: cannot be replaced from inside.
    fn argv_with_socket(
        &self,
        program: &Path,
        args: &[&str],
        socket: Option<&Path>,
    ) -> Vec<OsString> {
        let mut argv = bwrap_base_args();
        for dir in &self.read_only {
            bind_same(&mut argv, "--ro-bind", dir);
        }
        if let Some(socket) = socket {
            bind_same(&mut argv, "--ro-bind", socket);
        }
        // Exactly two directories are written, and both are their own: `--bind` on the path outside the sandbox
        // would give a piece of the host filesystem outside, and this is exactly what the sandbox does not do.
        bind_same(&mut argv, "--bind", &self.work);
        bind_same(&mut argv, "--bind", &self.tmp);
        argv.push("--chdir".into());
        argv.push(self.work.as_os_str().into());
        argv.push("--".into());
        argv.push(program.into());
        argv.extend(args.iter().map(OsString::from));
        argv
    }

    /// Command for running inside the sandbox. `write` — directory to which the command is addressed
    /// for writing; `budget` — budget of execution, which must fit within the window.
    pub fn command(
        &self,
        write: &Path,
        program: &Path,
        args: &[&str],
        budget: Duration,
    ) -> Result<Command, SandboxError> {
        self.command_with_socket(write, program, args, budget, None)
    }

    /// Command with channel: the file unix-socket is mounted inside as `--ro-bind`.
    /// Path is checked BEFORE the run: the socket in the writable tree is closed by bind'ing
    /// working copy, and a missing or substituted file - this is the absence of a channel,
    /// and not the permission. `--unshare-net` at the same time, it is not removed.
    pub fn command_with_socket(
        &self,
        write: &Path,
        program: &Path,
        args: &[&str],
        budget: Duration,
        socket: Option<&Path>,
    ) -> Result<Command, SandboxError> {
        self.preflight(write, budget)?;
        if let Some(socket) = socket {
            self.check_socket(socket)?;
        }
        let helper = landlock_helper()?;
        let mut command = Command::new("bwrap");
        command.args(self.argv_with_landlock(program, args, socket, None, &helper));
        clear_environment_to_allowlist(&mut command);
        command.env("TMPDIR", &self.tmp);
        Ok(command)
    }

    /// Like `command_with_socket`, plus a host Unix socket where the sandbox
    /// helper delivers a seccomp user-notify listener fd (`SCM_RIGHTS`).
    pub fn command_with_notify(
        &self,
        write: &Path,
        program: &Path,
        args: &[&str],
        budget: Duration,
        notify_socket: &Path,
    ) -> Result<Command, SandboxError> {
        self.preflight(write, budget)?;
        self.check_socket(notify_socket)?;
        let helper = landlock_helper()?;
        let mut command = Command::new("bwrap");
        command.args(self.argv_with_landlock(program, args, None, Some(notify_socket), &helper));
        clear_environment_to_allowlist(&mut command);
        command.env("TMPDIR", &self.tmp);
        Ok(command)
    }

    /// `argv` remains as the description of a clean bwrap-run; Landlock is added only
    /// in `command`, because helper is already a process inside namespace. So
    /// `Command::get_program()` still `bwrap`, and `seccomp_spike` continues
    /// to insert `--seccomp` until the first `--`.
    fn argv_with_landlock(
        &self,
        program: &Path,
        args: &[&str],
        socket: Option<&Path>,
        notify: Option<&Path>,
        helper: &Path,
    ) -> Vec<OsString> {
        let mut argv = self.argv_with_socket(program, args, socket);
        if let Some(notify) = notify {
            let chdir = argv
                .iter()
                .position(|arg| arg == OsStr::new("--chdir"))
                .expect("sandbox argv always has `--chdir`");
            argv.splice(
                chdir..chdir,
                [
                    OsString::from("--ro-bind"),
                    notify.as_os_str().to_owned(),
                    notify.as_os_str().to_owned(),
                ],
            );
        }
        let separator = argv
            .iter()
            .position(|arg| arg == OsStr::new("--"))
            .expect("sandbox argv always has `--`");
        let target: Vec<OsString> = argv.split_off(separator + 1);
        argv.pop();
        let chdir = argv
            .iter()
            .position(|arg| arg == OsStr::new("--chdir"))
            .expect("sandbox argv always has `--chdir`");
        argv.splice(
            chdir..chdir,
            [
                OsString::from("--ro-bind"),
                helper.as_os_str().to_owned(),
                OsString::from(HELPER_INSIDE_PATH),
            ],
        );
        argv.push("--".into());
        argv.push(HELPER_INSIDE_PATH.into());
        argv.push(HELPER_MODE.into());
        for path in &self.read_only {
            argv.push("--ro".into());
            argv.push(path.into());
        }
        if let Some(socket) = socket {
            argv.push("--ro".into());
            argv.push(socket.into());
        }
        if let Some(notify) = notify {
            argv.push("--seccomp-notify".into());
            argv.push(notify.into());
        }
        argv.push("--rw".into());
        argv.push(self.work.as_os_str().into());
        argv.push("--rw".into());
        argv.push(self.tmp.as_os_str().into());
        argv.push("--".into());
        argv.extend(target);
        argv
    }

    /// THREE DIFFERENT refusals instead of one 'not suitable': place, absence and non-socket are fixed
    /// Differently, and 'not looked at' should not become 'allowed'.
    fn check_socket(&self, socket: &Path) -> Result<(), SandboxError> {
        let path = normalize(socket);
        let (work, tmp) = (normalize(&self.work), normalize(&self.tmp));
        if path.starts_with(&work) || path.starts_with(&tmp) {
            return Err(SandboxError::SocketInside { path });
        }
        // `symlink_metadata`, not `metadata`: Socket link is a channel substitution.
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(SandboxError::SocketMissing { path })
            }
            Err(source) => return Err(SandboxError::SocketUnreadable { path, source }),
        };
        if !meta.file_type().is_socket() {
            return Err(SandboxError::SocketNotSocket { path });
        }
        // The ancestor link could have translated the external lexical path inside the writable tree.
        // Allow the socket and both roots and repeat the check by FS.
        let resolved = resolve_existing(&path)?;
        let work_canon = resolve_existing(&work)?;
        let tmp_canon = resolve_existing(&tmp)?;
        if resolved.starts_with(&work_canon) || resolved.starts_with(&tmp_canon) {
            return Err(SandboxError::SocketInside { path: resolved });
        }
        Ok(())
    }

    /// All refusals - before the run, and all three - about the sandbox. The order is not important: each
    /// refusal names its culprit, and none means 'run failed'.
    fn preflight(&self, write: &Path, budget: Duration) -> Result<(), SandboxError> {
        // `symlink_metadata`, not `exists`: broken link `.git` — also a story, not a
        // absence. The absence of metadata reading does not become resolution.
        let history = self.work.join(".git");
        match std::fs::symlink_metadata(&history) {
            Ok(_) => return Err(SandboxError::History { path: history }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(SandboxError::Unresolved {
                    path: history,
                    source,
                })
            }
        }
        if budget > self.window {
            return Err(SandboxError::Unfit {
                window: self.window,
                budget,
            });
        }
        let root_lexical = normalize(&self.work);
        let path_lexical = normalize(write);
        // Lexical check remains first: it does not depend on FS and keeps the exact
        // normalized path in the refusal for components that do not yet exist.
        if !path_lexical.starts_with(&root_lexical) {
            return Err(SandboxError::Outside {
                root: root_lexical,
                path: path_lexical,
            });
        }
        // Then the boundary is confirmed by FS. The root must be a real directory without
        // symlink-components; otherwise `--bind` mounted the wrong tree, which
        // was checked. `canonicalize` also catches `/proc/...` and links upwards.
        let root = resolve_existing(&root_lexical)?;
        if root != root_lexical || !root.is_dir() {
            return Err(SandboxError::Outside {
                root: root_lexical,
                path: root,
            });
        }
        let path = resolve_maybe_missing(&path_lexical)?;
        if !path.starts_with(&root) {
            return Err(SandboxError::Outside { root, path });
        }
        // A hard link is no different from a regular file when canonicalize: its inode
        // available by name from outside. Allow only single regular files.
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if !meta.is_dir() && meta.nlink() > 1 {
                return Err(SandboxError::Hardlink { path });
            }
        }
        Ok(())
    }
}

fn resolve_existing(path: &Path) -> Result<PathBuf, SandboxError> {
    std::fs::canonicalize(path).map_err(|source| SandboxError::Unresolved {
        path: path.to_path_buf(),
        source,
    })
}

/// Allow existing part of the path through FS, and attach the non-existing tail back.
/// So symlink in any existing ancestor is resolved before checking the boundary.
fn resolve_maybe_missing(path: &Path) -> Result<PathBuf, SandboxError> {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return Ok(resolved);
    }
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        match std::fs::symlink_metadata(current) {
            Ok(_) => {
                let mut resolved =
                    std::fs::canonicalize(current).map_err(|source| SandboxError::Unresolved {
                        path: current.to_path_buf(),
                        source,
                    })?;
                for part in missing.iter().rev() {
                    resolved.push(part);
                }
                return Ok(normalize(&resolved));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = current.file_name() else {
                    return Err(SandboxError::Unresolved {
                        path: path.to_path_buf(),
                        source: err,
                    });
                };
                missing.push(name.to_os_string());
                let Some(parent) = current.parent() else {
                    return Err(SandboxError::Unresolved {
                        path: path.to_path_buf(),
                        source: err,
                    });
                };
                current = parent;
            }
            Err(source) => {
                return Err(SandboxError::Unresolved {
                    path: current.to_path_buf(),
                    source,
                })
            }
        }
    }
}

/// Lexical normalization: `..` and `.` Solved by hand, without FS. `canonicalize` Would have lost
/// non-existent path, and it's impossible to resolve "by existence" — then the boundary check was lying
/// would be exactly where it's dangerous. Up to `/` we do not go up: there is nothing to give.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Find the binary that understands helper-mode. Alongside in the package
/// `stellwerk` and `stellwerk-task`; in tests — `target/debug/stellwerk-task`.
fn landlock_helper() -> Result<PathBuf, SandboxError> {
    let current =
        std::env::current_exe().map_err(|source| SandboxError::HelperLookup { source })?;
    let mut candidates = Vec::new();
    if helper_name(&current) {
        candidates.push(current.clone());
    }
    for ancestor in current.ancestors().take(10) {
        candidates.push(ancestor.join("stellwerk-task"));
        candidates.push(ancestor.join("stellwerk"));
    }
    if let Some(found) = candidates
        .into_iter()
        .find(|candidate| executable(candidate))
    {
        return Ok(found);
    }
    Err(SandboxError::HelperMissing { path: current })
}

fn helper_name(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name == "stellwerk" || name == "stellwerk-task")
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    meta.is_file() && meta.permissions().mode() & 0o111 != 0
}
