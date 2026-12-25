use std::path::PathBuf;

use rusqlite::{params, Row};

use super::{CleanupState, RegistryError, RunId, RunPaths, RunRegistry, RunState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub run_id: RunId,
    pub task_id: String,
    pub pid: Option<u32>,
    pub pgid: Option<u32>,
    pub pid_start_ticks: Option<u64>,
    pub state: RunState,
    pub cleanup: CleanupState,
    pub paths: RunPaths,
    pub sandbox: String,
    pub started_at: String,
    pub cancel_requested_at: Option<String>,
    pub finished_at: Option<String>,
    pub exit_code: Option<i32>,
    pub detail: Option<String>,
}

impl RunRegistry {
    pub fn get(&self, run_id: &RunId) -> Result<Option<RunRecord>, RegistryError> {
        let mut statement = self
            .conn
            .prepare(&format!("{SELECT_RUN} WHERE run_id = ?1"))?;
        match statement.query_row(params![run_id.as_str()], row_to_record) {
            Ok(record) => Ok(Some(record)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn list(&self) -> Result<Vec<RunRecord>, RegistryError> {
        let mut statement = self
            .conn
            .prepare(&format!("{SELECT_RUN} ORDER BY started_at, run_id"))?;
        let rows = statement.query_map([], row_to_record)?;
        let mut records = Vec::new();
        for row in rows {
            records.push(row?);
        }
        Ok(records)
    }
}

const SELECT_RUN: &str = "SELECT run_id, task_id, pid, pgid, pid_start_ticks, state, cleanup,
            run_root, workspace, tmp, socket_dir, sandbox, receipt_store,
            ledger, log, started_at, cancel_requested_at, finished_at,
            exit_code, detail
     FROM runs";

fn row_to_record(row: &Row<'_>) -> rusqlite::Result<RunRecord> {
    let state: String = row.get(5)?;
    let cleanup: String = row.get(6)?;
    let state = RunState::parse(&state).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let cleanup = CleanupState::parse(&cleanup).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let run_root: String = row.get(7)?;
    let workspace: String = row.get(8)?;
    let tmp: String = row.get(9)?;
    let socket_dir: String = row.get(10)?;
    let log: String = row.get(14)?;
    let run_id: String = row.get(0)?;
    Ok(RunRecord {
        run_id: RunId::parse(&run_id).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        task_id: row.get(1)?,
        pid: row.get::<_, Option<i64>>(2)?.map(|value| value as u32),
        pgid: row.get::<_, Option<i64>>(3)?.map(|value| value as u32),
        pid_start_ticks: row.get::<_, Option<i64>>(4)?.map(|value| value as u64),
        state,
        cleanup,
        paths: RunPaths {
            run_root: PathBuf::from(run_root),
            workspace: PathBuf::from(workspace),
            tmp: PathBuf::from(tmp),
            socket_dir: PathBuf::from(socket_dir),
            receipt_store: row
                .get::<_, Option<String>>(12)?
                .map(PathBuf::from)
                .unwrap_or_default(),
            ledger: row
                .get::<_, Option<String>>(13)?
                .map(PathBuf::from)
                .unwrap_or_default(),
            log: PathBuf::from(log),
        },
        sandbox: row.get(11)?,
        started_at: row.get(15)?,
        cancel_requested_at: row.get(16)?,
        finished_at: row.get(17)?,
        exit_code: row.get::<_, Option<i64>>(18)?.map(|value| value as i32),
        detail: row.get(19)?,
    })
}
