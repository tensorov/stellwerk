use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection};

use super::identity::{
    default_registry_dir, now_text, path_text, read_pid_pgid, read_pid_start_ticks, set_mode,
};
use super::{RegistryError, RunId, RunPaths, RunState};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS runs (
    run_id             TEXT PRIMARY KEY,
    task_id            TEXT NOT NULL,
    pid                INTEGER,
    pgid               INTEGER,
    pid_start_ticks    INTEGER,
    state              TEXT NOT NULL,
    cleanup            TEXT NOT NULL,
    run_root           TEXT NOT NULL,
    workspace          TEXT NOT NULL,
    tmp                TEXT NOT NULL,
    socket_dir         TEXT NOT NULL,
    sandbox            TEXT NOT NULL,
    receipt_store      TEXT,
    ledger             TEXT,
    log                TEXT NOT NULL,
    started_at         TEXT NOT NULL,
    cancel_requested_at TEXT,
    finished_at        TEXT,
    exit_code          INTEGER,
    detail             TEXT
);
CREATE INDEX IF NOT EXISTS runs_by_task ON runs(task_id, started_at);
";

pub struct RunRegistry {
    pub(crate) conn: Connection,
    pub(crate) dir: PathBuf,
}

impl RunRegistry {
    pub fn open_default() -> Result<Self, RegistryError> {
        Self::open(&default_registry_dir()?)
    }

    pub fn open(dir: &Path) -> Result<Self, RegistryError> {
        fs::create_dir_all(dir).map_err(|e| {
            RegistryError::Io(format!(
                "create registry directory `{}`: {e}",
                dir.display()
            ))
        })?;
        set_mode(dir, 0o700)?;
        let db_path = dir.join("registry.db");
        let conn = Connection::open(&db_path)
            .map_err(|e| RegistryError::Sqlite(format!("open `{}`: {e}", db_path.display())))?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|e| RegistryError::Sqlite(e.to_string()))?;
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL;");
        conn.execute_batch("PRAGMA synchronous=NORMAL;")
            .map_err(|e| RegistryError::Sqlite(e.to_string()))?;
        conn.execute_batch(SCHEMA)?;
        set_mode(&db_path, 0o600)?;
        Ok(Self {
            conn,
            dir: dir.to_path_buf(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn insert_starting(
        &self,
        run_id: &RunId,
        task_id: &str,
        paths: &RunPaths,
        sandbox: &str,
    ) -> Result<(), RegistryError> {
        self.conn.execute(
            "INSERT INTO runs (
                run_id, task_id, pid, pgid, pid_start_ticks, state, cleanup,
                run_root, workspace, tmp, socket_dir, sandbox, receipt_store, ledger,
                log, started_at
             ) VALUES (?1, ?2, NULL, NULL, NULL, 'Starting', 'Pending',
                ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, ?9)",
            params![
                run_id.as_str(),
                task_id,
                path_text(&paths.run_root),
                path_text(&paths.workspace),
                path_text(&paths.tmp),
                path_text(&paths.socket_dir),
                sandbox,
                path_text(&paths.log),
                now_text()
            ],
        )?;
        Ok(())
    }

    pub fn set_process(
        &self,
        run_id: &RunId,
        pid: u32,
        pgid: u32,
        start_ticks: u64,
    ) -> Result<(), RegistryError> {
        let changed = self.conn.execute(
            "UPDATE runs SET pid = ?2, pgid = ?3, pid_start_ticks = ?4 WHERE run_id = ?1",
            params![run_id.as_str(), pid, pgid, start_ticks],
        )?;
        if changed == 0 {
            return Err(RegistryError::NotFound(run_id.to_string()));
        }
        Ok(())
    }

    pub fn register_self(&self, run_id: &RunId) -> Result<(), RegistryError> {
        let pid = std::process::id();
        let ticks = read_pid_start_ticks(pid)?
            .ok_or_else(|| RegistryError::Invalid(format!("current pid {pid} is gone")))?;
        let pgid = read_pid_pgid(pid)?.ok_or_else(|| {
            RegistryError::Invalid(format!("current pid {pid} has no process group"))
        })?;
        self.set_process(run_id, pid, pgid, ticks)
    }

    pub fn mark_running(
        &self,
        run_id: &RunId,
        receipt_store: &Path,
        ledger: &Path,
    ) -> Result<(), RegistryError> {
        let changed = self.conn.execute(
            "UPDATE runs
             SET state = 'Running', receipt_store = ?2, ledger = ?3
             WHERE run_id = ?1 AND state = 'Starting'",
            params![run_id.as_str(), path_text(receipt_store), path_text(ledger)],
        )?;
        if changed == 0 {
            return Err(RegistryError::Invalid(format!(
                "run `{run_id}` is not Starting; it may have been cancelled"
            )));
        }
        Ok(())
    }

    pub fn mark_terminal(
        &self,
        run_id: &RunId,
        state: RunState,
        exit_code: Option<i32>,
        detail: Option<&str>,
    ) -> Result<(), RegistryError> {
        if !state.is_terminal() {
            return Err(RegistryError::Invalid(format!(
                "`{}` is not a terminal run state",
                state.as_str()
            )));
        }
        let allowed = match state {
            RunState::Cancelled | RunState::Lost => "('Starting', 'Running', 'Cancelling')",
            RunState::Exited | RunState::Failed => "('Starting', 'Running')",
            RunState::Starting | RunState::Running | RunState::Cancelling => unreachable!(),
        };
        let sql = format!(
            "UPDATE runs
             SET state = ?2, finished_at = ?3, exit_code = ?4, detail = ?5
             WHERE run_id = ?1 AND state IN {allowed}"
        );
        let changed = self.conn.execute(
            &sql,
            params![
                run_id.as_str(),
                state.as_str(),
                now_text(),
                exit_code,
                detail
            ],
        )?;
        if changed == 0 {
            let current = self
                .get(run_id)?
                .ok_or_else(|| RegistryError::NotFound(run_id.to_string()))?;
            if !current.state.is_terminal() {
                return Err(RegistryError::Invalid(format!(
                    "run `{run_id}` is in state {} and cannot become {}",
                    current.state.as_str(),
                    state.as_str()
                )));
            }
        }
        Ok(())
    }
}
