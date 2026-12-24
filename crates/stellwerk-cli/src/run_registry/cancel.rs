use std::time::Duration;

use rusqlite::params;

use super::identity::{now_text, process_matches, signal_group, wait_gone};
use super::{CancelOutcome, RegistryError, RunId, RunRegistry, RunState};

impl RunRegistry {
    pub fn request_cancel(&self, run_id: &RunId) -> Result<(), RegistryError> {
        let changed = self.conn.execute(
            "UPDATE runs
             SET state = 'Cancelling', cancel_requested_at = COALESCE(cancel_requested_at, ?2)
             WHERE run_id = ?1 AND state IN ('Starting', 'Running', 'Cancelling')",
            params![run_id.as_str(), now_text()],
        )?;
        if changed == 0 {
            let current = self
                .get(run_id)?
                .ok_or_else(|| RegistryError::NotFound(run_id.to_string()))?;
            if !current.state.is_terminal() {
                return Err(RegistryError::Invalid(format!(
                    "run `{run_id}` is in state {} and cannot be cancelled",
                    current.state.as_str()
                )));
            }
        }
        Ok(())
    }

    pub fn cancel(&self, run_id: &RunId) -> Result<CancelOutcome, RegistryError> {
        self.cancel_with(run_id, &mut signal_group)
    }

    fn cancel_with<F>(&self, run_id: &RunId, signal: &mut F) -> Result<CancelOutcome, RegistryError>
    where
        F: FnMut(u32, &str) -> Result<(), RegistryError>,
    {
        let record = self
            .get(run_id)?
            .ok_or_else(|| RegistryError::NotFound(run_id.to_string()))?;
        if record.state.is_terminal() {
            self.cleanup(run_id)?;
            return Ok(CancelOutcome::AlreadyTerminal(record.state));
        }

        self.request_cancel(run_id)?;
        let record = self
            .get(run_id)?
            .ok_or_else(|| RegistryError::NotFound(run_id.to_string()))?;
        if record.state.is_terminal() {
            self.cleanup(run_id)?;
            return Ok(CancelOutcome::AlreadyTerminal(record.state));
        }

        let Some(pid) = record.pid else {
            return self.lost(run_id, "no pid recorded; nothing to signal");
        };
        let Some(pgid) = record.pgid else {
            return self.lost(run_id, "no pgid recorded; nothing to signal");
        };
        if pgid != pid {
            return self.lost(
                run_id,
                &format!("unexpected process group: pid={pid}, pgid={pgid}"),
            );
        }
        let Some(start_ticks) = record.pid_start_ticks else {
            return self.lost(run_id, "no process start ticks; identity is unverifiable");
        };

        match process_matches(pid, start_ticks) {
            Ok(true) => {}
            Ok(false) => {
                return self.lost(
                    run_id,
                    &format!("pid {pid} is gone or has been reused; not signalling"),
                )
            }
            Err(RegistryError::Unsupported(detail)) => {
                return Err(RegistryError::Unsupported(detail))
            }
            Err(error) => return Err(error),
        }

        if signal_or_gone(pid, pgid, start_ticks, "TERM", signal)? {
            return self.finish_cancel(run_id);
        }
        if wait_gone(pid, start_ticks, Duration::from_secs(5))? {
            return self.finish_cancel(run_id);
        }
        if signal_or_gone(pid, pgid, start_ticks, "KILL", signal)? {
            return self.finish_cancel(run_id);
        }
        if wait_gone(pid, start_ticks, Duration::from_secs(2))? {
            return self.finish_cancel(run_id);
        }

        self.conn.execute(
            "UPDATE runs SET cleanup = 'Partial', detail = ?2 WHERE run_id = ?1",
            params![run_id.as_str(), "process survived SIGTERM and SIGKILL"],
        )?;
        Err(RegistryError::SignalFailed(format!(
            "run `{run_id}` process {pid} survived SIGTERM and SIGKILL"
        )))
    }

    fn finish_cancel(&self, run_id: &RunId) -> Result<CancelOutcome, RegistryError> {
        self.mark_terminal(
            run_id,
            RunState::Cancelled,
            None,
            Some("cancelled by operator"),
        )?;
        self.cleanup(run_id)?;
        Ok(CancelOutcome::Cancelled)
    }

    fn lost(&self, run_id: &RunId, detail: &str) -> Result<CancelOutcome, RegistryError> {
        self.mark_terminal(run_id, RunState::Lost, None, Some(detail))?;
        self.cleanup(run_id)?;
        Ok(CancelOutcome::Lost(detail.to_owned()))
    }
}

/// Send `signal` to the verified process group. A failed `kill` means the
/// target is gone only when a fresh identity check says it disappeared; if it
/// is still alive, the signal failure remains an explicit error.
fn signal_or_gone<F>(
    pid: u32,
    pgid: u32,
    start_ticks: u64,
    signal_name: &str,
    signal: &mut F,
) -> Result<bool, RegistryError>
where
    F: FnMut(u32, &str) -> Result<(), RegistryError>,
{
    match signal(pgid, signal_name) {
        Ok(()) => Ok(false),
        Err(error) => match process_matches(pid, start_ticks) {
            Ok(false) => Ok(true),
            Ok(true) => Err(error),
            Err(RegistryError::Unsupported(detail)) => Err(RegistryError::Unsupported(detail)),
            Err(other) => Err(other),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    use super::super::identity::{read_pid_pgid, read_pid_start_ticks};
    use super::super::{RunPaths, RunRegistry};
    use super::*;

    #[test]
    fn cancel_succeeds_when_process_disappears_before_sigterm() {
        let root = std::env::temp_dir().join(format!(
            "stellwerk-cancel-race-{}-{}",
            std::process::id(),
            RunId::generate()
        ));
        fs::create_dir_all(&root).expect("create test root");
        let registry = RunRegistry::open(&root.join("registry")).expect("open registry");
        let run_id = RunId::generate();
        let paths = RunPaths::from_root(root.join("run"));
        registry
            .insert_starting(&run_id, "task-race", &paths, "none")
            .expect("insert starting run");

        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("spawn process in its own group");
        let pid = child.id();
        let pgid = read_pid_pgid(pid)
            .expect("read pgid")
            .expect("process pgid");
        let ticks = read_pid_start_ticks(pid)
            .expect("read start ticks")
            .expect("process start ticks");
        assert_eq!(pgid, pid, "child must lead its own process group");
        registry
            .set_process(&run_id, pid, pgid, ticks)
            .expect("register process");
        registry
            .mark_running(&run_id, &paths.receipt_store, &paths.ledger)
            .expect("mark running");

        let mut signal = |_pgid: u32, _signal: &str| {
            child.kill().expect("kill child");
            let _ = child.wait();
            Err::<(), RegistryError>(RegistryError::SignalFailed(
                "kill -TERM -- -pgid failed: No such process".to_owned(),
            ))
        };
        let outcome = registry
            .cancel_with(&run_id, &mut signal)
            .expect("cancel after target vanished");
        assert_eq!(outcome, CancelOutcome::Cancelled);
        let record = registry.get(&run_id).expect("read record").expect("record");
        assert_eq!(record.state, RunState::Cancelled);
        assert_eq!(record.detail.as_deref(), Some("cancelled by operator"));

        fs::remove_dir_all(&root).ok();
    }
}
