use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::RegistryError;

pub(super) fn default_registry_dir() -> Result<PathBuf, RegistryError> {
    if let Some(value) = std::env::var_os("STELLWERK_RUN_DIR") {
        if value.as_os_str().is_empty() {
            return Err(RegistryError::Unavailable(
                "STELLWERK_RUN_DIR is set but empty".to_owned(),
            ));
        }
        return Ok(PathBuf::from(value));
    }
    if let Some(value) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !value.as_os_str().is_empty() {
            return Ok(PathBuf::from(value).join("stellwerk/runs"));
        }
    }
    if let Some(value) = std::env::var_os("XDG_STATE_HOME") {
        if !value.as_os_str().is_empty() {
            return Ok(PathBuf::from(value).join("stellwerk/runs"));
        }
    }
    if let Some(value) = std::env::var_os("HOME") {
        if !value.as_os_str().is_empty() {
            return Ok(PathBuf::from(value).join(".local/state/stellwerk/runs"));
        }
    }
    Err(RegistryError::Unavailable(
        "no runtime directory: set STELLWERK_RUN_DIR, XDG_RUNTIME_DIR, XDG_STATE_HOME, or HOME"
            .to_owned(),
    ))
}

pub(super) fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub(super) fn now_text() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0);
    format!("unix:{seconds}")
}

pub(super) fn set_mode(path: &Path, mode: u32) -> Result<(), RegistryError> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path)
        .map_err(|e| RegistryError::Io(format!("metadata `{}`: {e}", path.display())))?
        .permissions();
    permissions.set_mode(mode);
    fs::set_permissions(path, permissions)
        .map_err(|e| RegistryError::Io(format!("chmod `{}`: {e}", path.display())))
}

pub(super) fn is_under(root: &Path, path: &Path) -> bool {
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    path.starts_with(root)
}

pub(super) fn process_matches(pid: u32, expected_ticks: u64) -> Result<bool, RegistryError> {
    match read_pid_stat(pid)? {
        Some((ticks, state)) => Ok(ticks == expected_ticks && state != 'Z' && state != 'X'),
        None => Ok(false),
    }
}

/// Identity of a process: pid, process group, and kernel start tick.
///
/// `start_ticks` disambiguates PID reuse: a recycled pid has different start
/// ticks, so `is_alive`/`same_as` reject it instead of treating it as the
/// original process.
#[derive(Debug, Clone, Copy)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub pgid: u32,
    pub start_ticks: u64,
}

impl ProcessIdentity {
    /// `Ok(None)` means the process is gone; a host without `/proc` is
    /// `RegistryError::Unsupported`, never a fabricated identity.
    pub fn capture(pid: u32) -> Result<Option<Self>, RegistryError> {
        let Some(start_ticks) = read_pid_start_ticks(pid)? else {
            return Ok(None);
        };
        let Some(pgid) = read_pid_pgid(pid)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            pid,
            pgid,
            start_ticks,
        }))
    }

    pub fn is_alive(&self) -> Result<bool, RegistryError> {
        process_matches(self.pid, self.start_ticks)
    }

    pub fn same_as(&self, other: &Self) -> bool {
        self.pid == other.pid && self.pgid == other.pgid && self.start_ticks == other.start_ticks
    }
}

pub(super) fn read_pid_start_ticks(pid: u32) -> Result<Option<u64>, RegistryError> {
    Ok(read_pid_stat(pid)?.map(|(ticks, _)| ticks))
}

fn read_pid_stat(pid: u32) -> Result<Option<(u64, char)>, RegistryError> {
    if !Path::new("/proc").is_dir() {
        return Err(RegistryError::Unsupported(
            "process identity requires Linux /proc".to_owned(),
        ));
    }
    let raw = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(RegistryError::Io(format!("read /proc/{pid}/stat: {error}"))),
    };
    let close = raw.rfind(')').ok_or_else(|| {
        RegistryError::Invalid(format!("/proc/{pid}/stat has no comm terminator"))
    })?;
    let fields: Vec<&str> = raw[close + 1..].split_whitespace().collect();
    let state = fields
        .first()
        .and_then(|field| field.chars().next())
        .ok_or_else(|| RegistryError::Invalid(format!("/proc/{pid}/stat has no state")))?;
    let ticks = fields
        .get(19)
        .ok_or_else(|| RegistryError::Invalid(format!("/proc/{pid}/stat is too short")))?
        .parse::<u64>()
        .map_err(|error| RegistryError::Invalid(format!("/proc/{pid}/stat starttime: {error}")))?;
    Ok(Some((ticks, state)))
}

pub(super) fn read_pid_pgid(pid: u32) -> Result<Option<u32>, RegistryError> {
    if !Path::new("/proc").is_dir() {
        return Err(RegistryError::Unsupported(
            "process group requires Linux /proc".to_owned(),
        ));
    }
    let raw = match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(raw) => raw,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(RegistryError::Io(format!("read /proc/{pid}/stat: {error}"))),
    };
    let close = raw.rfind(')').ok_or_else(|| {
        RegistryError::Invalid(format!("/proc/{pid}/stat has no comm terminator"))
    })?;
    let fields: Vec<&str> = raw[close + 1..].split_whitespace().collect();
    let pgid = fields
        .get(2)
        .ok_or_else(|| RegistryError::Invalid(format!("/proc/{pid}/stat is too short")))?
        .parse::<u32>()
        .map_err(|error| RegistryError::Invalid(format!("/proc/{pid}/stat pgrp: {error}")))?;
    Ok(Some(pgid))
}

pub(super) fn signal_group(pgid: u32, signal: &str) -> Result<(), RegistryError> {
    let output = Command::new("kill")
        .arg(format!("-{signal}"))
        .arg("--")
        .arg(format!("-{pgid}"))
        .output();
    match output {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(RegistryError::SignalFailed(format!(
            "kill -{signal} -- -{pgid} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(RegistryError::Unsupported(
            "`kill` is not available on PATH".to_owned(),
        )),
        Err(error) => Err(RegistryError::SignalFailed(format!(
            "kill -{signal} -- -{pgid}: {error}"
        ))),
    }
}

pub(super) fn wait_gone(pid: u32, ticks: u64, timeout: Duration) -> Result<bool, RegistryError> {
    let deadline = Instant::now() + timeout;
    loop {
        match process_matches(pid, ticks) {
            Ok(false) => return Ok(true),
            Ok(true) if Instant::now() >= deadline => return Ok(false),
            Ok(true) => std::thread::sleep(Duration::from_millis(25)),
            Err(RegistryError::Unsupported(detail)) => {
                return Err(RegistryError::Unsupported(detail))
            }
            Err(error) => return Err(error),
        }
    }
}
