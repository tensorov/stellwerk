use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use rusqlite::params;

use super::identity::{is_under, read_pid_start_ticks};
use super::{CleanupState, RegistryError, RunId, RunPaths, RunRegistry, RunState};

impl RunPaths {
    pub fn create(run_root: PathBuf) -> Result<Self, RegistryError> {
        let paths = Self::from_root(run_root);
        for dir in [
            &paths.run_root,
            &paths.workspace,
            &paths.tmp,
            &paths.socket_dir,
        ] {
            fs::create_dir_all(dir).map_err(|e| {
                RegistryError::Io(format!("create run directory `{}`: {e}", dir.display()))
            })?;
        }
        Ok(paths)
    }

    pub fn from_root(run_root: PathBuf) -> Self {
        Self {
            workspace: run_root.join("work"),
            tmp: run_root.join("tmp"),
            socket_dir: run_root.join("sock"),
            receipt_store: run_root.join("receipts.db"),
            ledger: run_root.join("evidence.db"),
            log: run_root.join("run.log"),
            run_root,
        }
    }
}

impl RunRegistry {
    pub fn cleanup(&self, run_id: &RunId) -> Result<CleanupState, RegistryError> {
        let record = self
            .get(run_id)?
            .ok_or_else(|| RegistryError::NotFound(run_id.to_string()))?;
        if record.cleanup == CleanupState::Done {
            return Ok(CleanupState::Done);
        }

        let mut partial = false;
        for path in [
            &record.paths.workspace,
            &record.paths.tmp,
            &record.paths.socket_dir,
        ] {
            if !path.exists() {
                continue;
            }
            if !is_under(&record.paths.run_root, path) {
                partial = true;
                continue;
            }
            if let Err(error) = fs::remove_dir_all(path) {
                partial = true;
                eprintln!("cleanup `{}`: {error}", path.display());
            }
        }
        let state = if partial {
            CleanupState::Partial
        } else {
            CleanupState::Done
        };
        self.conn.execute(
            "UPDATE runs SET cleanup = ?2 WHERE run_id = ?1",
            params![run_id.as_str(), state.as_str()],
        )?;
        Ok(state)
    }

    pub fn read_log(&self, run_id: &RunId) -> Result<String, RegistryError> {
        let path = self.validated_log_path(run_id)?;
        fs::read_to_string(&path)
            .map_err(|error| RegistryError::Io(format!("read `{}`: {error}", path.display())))
    }

    /// Stream a run log, then keep emitting appended bytes until the run is
    /// terminal. Bounded: it always returns after the terminal state and a
    /// final drain, so `logs -f` can never follow a finished run forever.
    pub fn follow_log(
        &self,
        run_id: &RunId,
        mut emit: impl FnMut(&str),
    ) -> Result<(), RegistryError> {
        let path = self.validated_log_path(run_id)?;
        let mut file = fs::File::open(&path)
            .map_err(|error| RegistryError::Io(format!("open `{}`: {error}", path.display())))?;
        let mut offset = 0_u64;
        let mut pending: Vec<u8> = Vec::new();
        let mut drain = || -> Result<(), RegistryError> {
            file.seek(SeekFrom::Start(offset)).map_err(|error| {
                RegistryError::Io(format!("seek `{}`: {error}", path.display()))
            })?;
            let mut buffer = [0_u8; 8192];
            loop {
                match file.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        offset += count as u64;
                        pending.extend_from_slice(&buffer[..count]);
                        emit_valid_utf8(&mut pending, &mut emit);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        return Err(RegistryError::Io(format!(
                            "read `{}`: {error}",
                            path.display()
                        )))
                    }
                }
            }
            Ok(())
        };

        loop {
            drain()?;
            let record = self
                .get(run_id)?
                .ok_or_else(|| RegistryError::NotFound(run_id.to_string()))?;
            if record.state.is_terminal() {
                // Re-drain after observing terminal: bytes written between the
                // first drain and the state read still belong to this run.
                drain()?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn validated_log_path(&self, run_id: &RunId) -> Result<PathBuf, RegistryError> {
        let record = self
            .get(run_id)?
            .ok_or_else(|| RegistryError::NotFound(run_id.to_string()))?;
        validate_log_path(&record.paths)
    }

    pub fn spawn_detached(
        &self,
        run_id: &RunId,
        task_id: &str,
        paths: &RunPaths,
        command: &mut Command,
    ) -> Result<(), RegistryError> {
        self.insert_starting(run_id, task_id, paths, "none")?;
        let log = match fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&paths.log)
        {
            Ok(file) => file,
            Err(error) => {
                self.mark_terminal(
                    run_id,
                    RunState::Failed,
                    None,
                    Some("could not open run log"),
                )?;
                self.cleanup(run_id)?;
                return Err(RegistryError::Io(format!(
                    "open run log `{}`: {error}",
                    paths.log.display()
                )));
            }
        };
        let stderr = log.try_clone().map_err(|error| {
            RegistryError::Io(format!("clone run log `{}`: {error}", paths.log.display()))
        })?;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(stderr))
            .process_group(0);

        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                self.mark_terminal(
                    run_id,
                    RunState::Failed,
                    None,
                    Some("could not spawn detached run"),
                )?;
                self.cleanup(run_id)?;
                return Err(RegistryError::Io(format!(
                    "spawn detached run `{run_id}`: {error}"
                )));
            }
        };
        let pid = child.id();
        let ticks = match read_pid_start_ticks(pid)? {
            Some(ticks) => ticks,
            None => {
                let _ = child.kill();
                let _ = child.wait();
                self.mark_terminal(
                    run_id,
                    RunState::Lost,
                    None,
                    Some("detached process disappeared before registration"),
                )?;
                self.cleanup(run_id)?;
                return Err(RegistryError::Invalid(format!(
                    "detached process {pid} disappeared before registration"
                )));
            }
        };
        if let Err(error) = self.set_process(run_id, pid, pid, ticks) {
            let _ = child.kill();
            let _ = child.wait();
            self.mark_terminal(
                run_id,
                RunState::Failed,
                None,
                Some("could not record detached process identity"),
            )?;
            self.cleanup(run_id)?;
            return Err(error);
        }
        Ok(())
    }
}

fn validate_log_path(paths: &RunPaths) -> Result<PathBuf, RegistryError> {
    let canonical_root = match paths.run_root.canonicalize() {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(RegistryError::NoLog(format!(
                "run root `{}` is gone",
                paths.run_root.display()
            )))
        }
        Err(error) => {
            return Err(RegistryError::Io(format!(
                "canonicalize run root `{}`: {error}",
                paths.run_root.display()
            )))
        }
    };

    match paths.log.canonicalize() {
        Ok(log) if log.starts_with(&canonical_root) => Ok(log),
        Ok(log) => Err(RegistryError::Invalid(format!(
            "log `{}` resolves to `{}`, outside run root `{}`",
            paths.log.display(),
            log.display(),
            paths.run_root.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let Some(parent) = paths.log.parent() else {
                return Err(RegistryError::Invalid(format!(
                    "log `{}` has no parent directory",
                    paths.log.display()
                )));
            };
            match parent.canonicalize() {
                Ok(parent) if parent.starts_with(&canonical_root) => Err(RegistryError::NoLog(
                    format!("run log `{}` is missing", paths.log.display()),
                )),
                Ok(_) => Err(RegistryError::Invalid(format!(
                    "log parent `{}` resolves outside run root `{}`",
                    parent.display(),
                    paths.run_root.display()
                ))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Err(RegistryError::NoLog(
                    format!("run log `{}` is missing", paths.log.display()),
                )),
                Err(error) => Err(RegistryError::Io(format!(
                    "canonicalize log parent `{}`: {error}",
                    parent.display()
                ))),
            }
        }
        Err(error) => Err(RegistryError::Io(format!(
            "canonicalize log `{}`: {error}",
            paths.log.display()
        ))),
    }
}

fn emit_valid_utf8(pending: &mut Vec<u8>, emit: &mut impl FnMut(&str)) {
    loop {
        match std::str::from_utf8(pending) {
            Ok(text) => {
                if !text.is_empty() {
                    emit(text);
                }
                pending.clear();
                return;
            }
            Err(error) => {
                let valid_up_to = error.valid_up_to();
                let invalid_len = error.error_len();
                if valid_up_to > 0 {
                    if let Ok(text) = std::str::from_utf8(&pending[..valid_up_to]) {
                        emit(text);
                    }
                    pending.drain(..valid_up_to);
                }
                match invalid_len {
                    Some(len) => {
                        pending.drain(..len);
                    }
                    None => return,
                }
            }
        }
    }
}
