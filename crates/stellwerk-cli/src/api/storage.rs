use std::collections::BTreeMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::http::Response;

pub enum Reservation {
    New,
    Replay(Response),
    Conflict,
    InProgress,
}

pub struct Operation {
    pub id: String,
    pub kind: String,
    pub status: String,
    pub subject_id: String,
    pub created_at: i64,
    pub updated_at: i64,
}

pub struct FleetApproval {
    pub job_id: String,
    pub task_id: String,
    pub approver_id: String,
    pub request_hash: String,
}

fn connect(path: &Path) -> Result<Connection, String> {
    let conn = Connection::open(path).map_err(|error| error.to_string())?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|error| error.to_string())?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;",
    )
    .map_err(|error| error.to_string())?;
    Ok(conn)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub fn init(path: &Path) -> Result<(), String> {
    let conn = connect(path)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS api_idempotency (
             key TEXT PRIMARY KEY,
             fingerprint TEXT NOT NULL,
             status INTEGER NOT NULL,
             headers TEXT NOT NULL,
             body BLOB NOT NULL,
             created_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS api_operation (
             id TEXT PRIMARY KEY,
             kind TEXT NOT NULL,
             status TEXT NOT NULL,
             subject_id TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS api_approval_route (
             task_id TEXT PRIMARY KEY,
             approver_id TEXT NOT NULL,
             updated_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS api_fleet_approval (
             job_id TEXT PRIMARY KEY,
             task_id TEXT NOT NULL,
             approver_id TEXT NOT NULL,
             request_hash TEXT NOT NULL UNIQUE,
             created_at INTEGER NOT NULL
         );",
    )
    .map_err(|error| error.to_string())
}

pub fn reserve(path: &Path, key: &str, fingerprint: &str) -> Result<Reservation, String> {
    let mut conn = connect(path)?;
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| error.to_string())?;
    let existing = transaction
        .query_row(
            "SELECT fingerprint, status, headers, body FROM api_idempotency WHERE key = ?1",
            params![key],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                ))
            },
        )
        .optional()
        .map_err(|error| error.to_string())?;
    if let Some((stored_fingerprint, status, headers_json, body)) = existing {
        if stored_fingerprint != fingerprint {
            return Ok(Reservation::Conflict);
        }
        if status == 0 {
            return Ok(Reservation::InProgress);
        }
        let status = u16::try_from(status).map_err(|error| error.to_string())?;
        let headers: BTreeMap<String, String> =
            serde_json::from_str(&headers_json).map_err(|error| error.to_string())?;
        return Ok(Reservation::Replay(Response {
            status,
            headers,
            body,
        }));
    }
    transaction
        .execute(
            "INSERT INTO api_idempotency (key, fingerprint, status, headers, body, created_at)
             VALUES (?1, ?2, 0, '{}', X'', ?3)",
            params![key, fingerprint, now()],
        )
        .map_err(|error| error.to_string())?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(Reservation::New)
}

pub fn save_response(path: &Path, key: &str, response: &Response) -> Result<(), String> {
    let conn = connect(path)?;
    let headers = serde_json::to_string(&response.headers).map_err(|error| error.to_string())?;
    conn.execute(
        "UPDATE api_idempotency
            SET status = ?2, headers = ?3, body = ?4
          WHERE key = ?1",
        params![key, i64::from(response.status), headers, response.body],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn release(path: &Path, key: &str) -> Result<(), String> {
    let conn = connect(path)?;
    conn.execute(
        "DELETE FROM api_idempotency WHERE key = ?1 AND status = 0",
        params![key],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn insert_operation(
    path: &Path,
    id: &str,
    kind: &str,
    status: &str,
    subject_id: &str,
) -> Result<(), String> {
    let conn = connect(path)?;
    let timestamp = now();
    conn.execute(
        "INSERT INTO api_operation (id, kind, status, subject_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
        params![id, kind, status, subject_id, timestamp],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn get_operation(path: &Path, id: &str) -> Result<Option<Operation>, String> {
    let conn = connect(path)?;
    conn.query_row(
        "SELECT id, kind, status, subject_id, created_at, updated_at
           FROM api_operation
          WHERE id = ?1",
        params![id],
        |row| {
            Ok(Operation {
                id: row.get(0)?,
                kind: row.get(1)?,
                status: row.get(2)?,
                subject_id: row.get(3)?,
                created_at: row.get(4)?,
                updated_at: row.get(5)?,
            })
        },
    )
    .optional()
    .map_err(|error| error.to_string())
}

pub fn put_route(path: &Path, task_id: &str, approver_id: &str) -> Result<(), String> {
    let conn = connect(path)?;
    conn.execute(
        "INSERT INTO api_approval_route (task_id, approver_id, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(task_id) DO UPDATE SET approver_id = excluded.approver_id,
                                             updated_at = excluded.updated_at",
        params![task_id, approver_id, now()],
    )
    .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn get_route(path: &Path, task_id: &str) -> Result<Option<String>, String> {
    let conn = connect(path)?;
    conn.query_row(
        "SELECT approver_id FROM api_approval_route WHERE task_id = ?1",
        params![task_id],
        |row| row.get(0),
    )
    .optional()
    .map_err(|error| error.to_string())
}

pub fn delete_route(path: &Path, task_id: &str) -> Result<bool, String> {
    let conn = connect(path)?;
    let removed = conn
        .execute(
            "DELETE FROM api_approval_route WHERE task_id = ?1",
            params![task_id],
        )
        .map_err(|error| error.to_string())?;
    Ok(removed > 0)
}

pub fn put_fleet_approval(
    path: &Path,
    job_id: &str,
    task_id: &str,
    approver_id: &str,
    request_hash: &str,
) -> Result<FleetApproval, String> {
    let mut conn = connect(path)?;
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| error.to_string())?;
    let existing = transaction
        .query_row(
            "SELECT job_id, task_id, approver_id, request_hash
               FROM api_fleet_approval
              WHERE job_id = ?1 OR request_hash = ?2",
            params![job_id, request_hash],
            |row| {
                Ok(FleetApproval {
                    job_id: row.get(0)?,
                    task_id: row.get(1)?,
                    approver_id: row.get(2)?,
                    request_hash: row.get(3)?,
                })
            },
        )
        .optional()
        .map_err(|error| error.to_string())?;
    if let Some(existing) = existing {
        if existing.job_id == job_id
            && existing.task_id == task_id
            && existing.approver_id == approver_id
            && existing.request_hash == request_hash
        {
            return Ok(existing);
        }
        return Err("approval request conflict".to_owned());
    }
    transaction
        .execute(
            "INSERT INTO api_fleet_approval (job_id, task_id, approver_id, request_hash, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![job_id, task_id, approver_id, request_hash, now()],
        )
        .map_err(|error| error.to_string())?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(FleetApproval {
        job_id: job_id.to_owned(),
        task_id: task_id.to_owned(),
        approver_id: approver_id.to_owned(),
        request_hash: request_hash.to_owned(),
    })
}

pub fn get_fleet_approval_by_job(
    path: &Path,
    job_id: &str,
) -> Result<Option<FleetApproval>, String> {
    let conn = connect(path)?;
    conn.query_row(
        "SELECT job_id, task_id, approver_id, request_hash
           FROM api_fleet_approval
          WHERE job_id = ?1",
        params![job_id],
        |row| {
            Ok(FleetApproval {
                job_id: row.get(0)?,
                task_id: row.get(1)?,
                approver_id: row.get(2)?,
                request_hash: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(|error| error.to_string())
}

pub fn get_fleet_approval_by_hash(
    path: &Path,
    hash: &str,
) -> Result<Option<FleetApproval>, String> {
    let conn = connect(path)?;
    conn.query_row(
        "SELECT job_id, task_id, approver_id, request_hash
           FROM api_fleet_approval
          WHERE request_hash = ?1",
        params![hash],
        |row| {
            Ok(FleetApproval {
                job_id: row.get(0)?,
                task_id: row.get(1)?,
                approver_id: row.get(2)?,
                request_hash: row.get(3)?,
            })
        },
    )
    .optional()
    .map_err(|error| error.to_string())
}

pub fn ping(path: &Path) -> Result<(), String> {
    let conn = connect(path)?;
    conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub fn list_workspaces(path: &Path) -> Result<Vec<(String, u64)>, String> {
    let conn = connect(path)?;
    let mut statement = conn
        .prepare(
            "SELECT workspace_id, COUNT(*) FROM tasks
              WHERE workspace_id IS NOT NULL
              GROUP BY workspace_id ORDER BY workspace_id",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(|error| error.to_string())?;
    let mut workspaces = Vec::new();
    for row in rows {
        let (workspace, count) = row.map_err(|error| error.to_string())?;
        let count = u64::try_from(count).map_err(|error| error.to_string())?;
        workspaces.push((workspace, count));
    }
    Ok(workspaces)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn unwritable_db() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "stellwerk-storage-unwritable-{}-{}",
            std::process::id(),
            now()
        ));
        std::fs::create_dir_all(&root).expect("temp dir");
        root.join("missing").join("db.sqlite")
    }

    #[test]
    fn storage_helpers_propagate_open_failures() {
        let path = unwritable_db();
        let response = Response::empty(200);
        assert!(save_response(&path, "key", &response).is_err());
        assert!(release(&path, "key").is_err());
        assert!(ping(&path).is_err());
        assert!(list_workspaces(&path).is_err());
    }
}
