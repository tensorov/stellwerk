//! Landlock restriction, which is applied by the helper process before `exec`.
//!
//! `bwrap` it does not know Landlock, and `pre_exec` requires `unsafe`it is forbidden
//! the workspace policy. Therefore `Sandbox::command` starts within the namespace
//! the same binary in a hidden mode: it builds rules with a safe keystone
//! `landlock` and replaces itself with a target program.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use landlock::{
    path_beneath_rules, Access, AccessFs, BitFlags, CompatLevel, Compatible, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus, ABI,
};
use thiserror::Error;

use crate::m5::sandbox_bwrap::DYNAMIC_ETC_READ_ONLY;

/// The hidden argument argv[1] that the binary understands is the helper sandbox.
pub const HELPER_MODE: &str = "--stellwerk-landlock-exec";
/// The path to the helper within the namespace. The same on the host and within.
pub const HELPER_INSIDE_PATH: &str = "/.stellwerk-landlock-exec";

const RW: &str = "--rw";
const RO: &str = "--ro";
const SEPARATOR: &str = "--";
const SECCOMP_NOTIFY: &str = "--seccomp-notify";

/// The helper has failed. This is not a problem with the sandbox: the process has already been started, but the limit has been reached.
/// The system did not start, so the goal should not be run.
#[derive(Debug, Error)]
pub enum LandlockError {
    #[error("landlock policy: {message}")]
    Policy { message: String },
    #[error("landlock is not enforced: {message}")]
    NotEnforced { message: String },
    #[error("helper argv: {message}")]
    Argv { message: String },
    #[error("seccomp notify channel: {source}")]
    Seccomp {
        #[source]
        source: io::Error,
    },
    #[error("helper cannot exec `{program}`: {source}")]
    Exec {
        program: String,
        #[source]
        source: io::Error,
    },
}

impl LandlockError {
    fn policy(error: impl std::fmt::Display) -> Self {
        Self::Policy {
            message: error.to_string(),
        }
    }
}

/// If the process is started as a helper — execute it and return the exit code. Normal
/// returns `None` and goes to clap.
pub fn run_if_helper() -> Option<i32> {
    let mut argv = std::env::args_os();
    let _program = argv.next()?;
    if argv.next().as_deref() != Some(OsStr::new(HELPER_MODE)) {
        return None;
    }
    let args: Vec<OsString> = argv.collect();
    match run_helper(&args) {
        Ok(()) => Some(0),
        Err(error) => {
            eprintln!("stellwerk sandbox helper: {error}");
            Some(126)
        }
    }
}

struct HelperInvocation {
    read_only: Vec<PathBuf>,
    read_write: Vec<PathBuf>,
    seccomp_notify: Option<PathBuf>,
    program: PathBuf,
    args: Vec<OsString>,
}

fn run_helper(args: &[OsString]) -> Result<(), LandlockError> {
    let invocation = parse(args)?;
    let notify_stream = match &invocation.seccomp_notify {
        Some(path) => {
            Some(UnixStream::connect(path).map_err(|source| LandlockError::Seccomp { source })?)
        }
        None => None,
    };
    apply_policy(&invocation.read_only, &invocation.read_write)?;
    if let Some(stream) = notify_stream {
        let listener = crate::sys::install_open_notify_filter()
            .map_err(|source| LandlockError::Seccomp { source })?;
        crate::sys::send_fd(stream.as_raw_fd(), listener.as_raw_fd())
            .map_err(|source| LandlockError::Seccomp { source })?;
    }
    let mut command = Command::new(&invocation.program);
    command.args(&invocation.args);
    let source = command.exec();
    Err(LandlockError::Exec {
        program: invocation.program.to_string_lossy().into_owned(),
        source,
    })
}

fn parse(args: &[OsString]) -> Result<HelperInvocation, LandlockError> {
    let mut read_only = Vec::new();
    let mut read_write = Vec::new();
    let mut seccomp_notify = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == OsStr::new(SEPARATOR) {
            let program = args
                .get(index + 1)
                .cloned()
                .ok_or_else(|| LandlockError::Argv {
                    message: "missing target program after `--`".to_owned(),
                })?;
            return Ok(HelperInvocation {
                read_only,
                read_write,
                seccomp_notify,
                program: PathBuf::from(program),
                args: args[index + 2..].to_vec(),
            });
        }
        let path = args
            .get(index + 1)
            .cloned()
            .ok_or_else(|| LandlockError::Argv {
                message: format!("missing path after {}", arg.to_string_lossy()),
            })?;
        if arg == OsStr::new(SECCOMP_NOTIFY) {
            seccomp_notify = Some(PathBuf::from(path));
        } else if arg == OsStr::new(RO) {
            read_only.push(PathBuf::from(path));
        } else if arg == OsStr::new(RW) {
            read_write.push(PathBuf::from(path));
        } else {
            return Err(LandlockError::Argv {
                message: format!("unknown option {}", arg.to_string_lossy()),
            });
        }
        index += 2;
    }
    Err(LandlockError::Argv {
        message: "missing `--` and target program".to_owned(),
    })
}

// The V1 rights are the mandatory floor for every supported Landlock ABI.
// Newer rights (including ResolveUnix, added in ABI V9) are best-effort so
// kernels with an older ABI still enforce the baseline sandbox policy.
fn mandatory_access() -> BitFlags<AccessFs> {
    AccessFs::from_all(ABI::V1)
}

fn apply_policy(read_only: &[PathBuf], read_write: &[PathBuf]) -> Result<(), LandlockError> {
    let abi = ABI::V10;
    let handled = AccessFs::from_all(abi);
    let read = AccessFs::from_read(abi) | AccessFs::ResolveUnix;
    let ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(mandatory_access())
        .map_err(LandlockError::policy)?
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(handled)
        .map_err(LandlockError::policy)?
        .create()
        .map_err(LandlockError::policy)?;
    let ruleset = ruleset
        .add_rules(path_beneath_rules(
            allowed_read_only(read_only).iter().map(PathBuf::as_path),
            read,
        ))
        .map_err(LandlockError::policy)?;
    let ruleset = ruleset
        .add_rules(path_beneath_rules(
            writable_paths(read_write).iter().map(PathBuf::as_path),
            handled,
        ))
        .map_err(LandlockError::policy)?;
    let status = ruleset.restrict_self().map_err(LandlockError::policy)?;
    if status.ruleset == RulesetStatus::NotEnforced {
        return Err(LandlockError::NotEnforced {
            message: format!("{status:?}"),
        });
    }
    Ok(())
}

fn allowed_read_only(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut allowed = Vec::new();
    for path in paths {
        if path == Path::new("/") || path == Path::new("/etc") {
            continue;
        }
        if path.starts_with("/etc") {
            if !allowed_etc(path) {
                continue;
            }
        } else if is_ssh_path(path) {
            continue;
        }
        if path.exists() && !allowed.contains(path) {
            allowed.push(path.clone());
        }
    }
    for path in ["/proc", "/dev"] {
        let path = PathBuf::from(path);
        if path.exists() && !allowed.contains(&path) {
            allowed.push(path);
        }
    }
    for candidate in DYNAMIC_ETC_READ_ONLY {
        let path = PathBuf::from(candidate);
        if path.exists() && !allowed.contains(&path) {
            allowed.push(path);
        }
    }
    allowed
}

fn writable_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut allowed: Vec<PathBuf> = paths.iter().filter(|path| path.exists()).cloned().collect();
    for candidate in [
        "/dev/null",
        "/dev/zero",
        "/dev/full",
        "/dev/random",
        "/dev/urandom",
        "/dev/tty",
    ] {
        let path = PathBuf::from(candidate);
        if path.exists() && !allowed.contains(&path) {
            allowed.push(path);
        }
    }
    allowed
}

fn allowed_etc(path: &Path) -> bool {
    DYNAMIC_ETC_READ_ONLY.iter().any(|allowed| {
        let allowed = Path::new(allowed);
        path == allowed || path.starts_with(allowed)
    })
}

fn is_ssh_path(path: &Path) -> bool {
    if path
        .components()
        .any(|component| component.as_os_str() == ".ssh")
    {
        return true;
    }
    let Some(home) = std::env::var_os("HOME") else {
        return false;
    };
    let ssh = PathBuf::from(home).join(".ssh");
    path == ssh || path.starts_with(&ssh) || ssh.starts_with(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mandatory_access_is_v1_and_excludes_newer_resolve_unix() {
        let mandatory = mandatory_access();
        assert_eq!(mandatory, AccessFs::from_all(ABI::V1));
        assert!(!mandatory.contains(AccessFs::ResolveUnix));
    }
}
