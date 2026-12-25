//! E-03: durable SQLite queue with explicit leases, expiry, and bounded retries.
//!
//! `fleet_queue` is the source of truth. Expired leases are reconciled inside
//! the same immediate SQLite transaction as the next claim/ack/nack, so a
//! stale owner can never acknowledge a reassigned job.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use stellwerk_store::SqliteStore;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueState {
    Queued,
    Leased,
    Acked,
    Dead,
}

impl QueueState {
    fn parse(text: &str) -> Result<Self, QueueError> {
        match text {
            "queued" => Ok(Self::Queued),
            "leased" => Ok(Self::Leased),
            "acked" => Ok(Self::Acked),
            "dead" => Ok(Self::Dead),
            other => Err(QueueError::CorruptState(other.to_owned())),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Leased => "leased",
            Self::Acked => "acked",
            Self::Dead => "dead",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueJob {
    pub id: String,
    pub task_id: String,
    pub payload: String,
    pub state: QueueState,
    pub owner: Option<String>,
    pub lease_expires_at: Option<i64>,
    pub attempts: u32,
    pub max_attempts: u32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum QueueError {
    #[error("queue field `{0}` must not be empty")]
    EmptyField(&'static str),
    #[error("max_attempts must be at least one")]
    InvalidMaxAttempts,
    #[error("lease duration must be positive")]
    InvalidLease,
    #[error("job `{0}` already exists")]
    DuplicateJob(String),
    #[error("job `{0}` was not found")]
    NotFound(String),
    #[error("job `{job_id}` is not leased by `{owner}` (lease lost or expired)")]
    LeaseLost { job_id: String, owner: String },
    #[error("job `{job_id}` is in state {state:?}, not leased")]
    NotLeased { job_id: String, state: QueueState },
    #[error("queue row has unknown state `{0}`")]
    CorruptState(String),
    #[error("queue store: {0}")]
    Store(String),
}

#[derive(Debug, Clone)]
pub struct FleetQueue {
    path: PathBuf,
}

impl FleetQueue {
    pub fn open(path: &Path) -> Result<Self, QueueError> {
        SqliteStore::open(path).map_err(|error| QueueError::Store(error.to_string()))?;
        Ok(Self {
            path: path.to_owned(),
        })
    }

    pub fn enqueue(
        &self,
        id: &str,
        task_id: &str,
        payload: &str,
        max_attempts: u32,
    ) -> Result<QueueJob, QueueError> {
        if id.trim().is_empty() {
            return Err(QueueError::EmptyField("id"));
        }
        if task_id.trim().is_empty() {
            return Err(QueueError::EmptyField("task_id"));
        }
        if payload.trim().is_empty() {
            return Err(QueueError::EmptyField("payload"));
        }
        if max_attempts == 0 {
            return Err(QueueError::InvalidMaxAttempts);
        }
        let conn = self.connect()?;
        let stamp = "0";
        let inserted = conn.execute(
            "INSERT INTO fleet_queue
             (id, task_id, payload, state, owner, lease_expires_at, attempts, max_attempts, created_at, updated_at)
             VALUES (?1, ?2, ?3, 'queued', NULL, NULL, 0, ?4, ?5, ?5)",
            params![id, task_id, payload, i64::from(max_attempts), stamp],
        );
        if let Err(error) = inserted {
            if error.to_string().contains("UNIQUE") {
                return Err(QueueError::DuplicateJob(id.to_owned()));
            }
            return Err(QueueError::Store(error.to_string()));
        }
        self.get(id)?
            .ok_or_else(|| QueueError::Store("enqueued job vanished".to_owned()))
    }

    pub fn claim(
        &self,
        owner: &str,
        now_unix: i64,
        lease: Duration,
    ) -> Result<Option<QueueJob>, QueueError> {
        if owner.trim().is_empty() {
            return Err(QueueError::EmptyField("owner"));
        }
        let lease_seconds = i64::try_from(lease.as_secs()).map_err(|_| QueueError::InvalidLease)?;
        if lease_seconds <= 0 || lease.subsec_nanos() != 0 {
            return Err(QueueError::InvalidLease);
        }
        let expires = now_unix
            .checked_add(lease_seconds)
            .ok_or(QueueError::InvalidLease)?;
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(store_error)?;
        expire_leases(&tx, now_unix)?;
        let id: Option<String> = tx
            .query_row(
                "SELECT id FROM fleet_queue
                 WHERE state = 'queued' AND attempts < max_attempts
                 ORDER BY created_at, id LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(store_error)?;
        let Some(id) = id else {
            tx.commit().map_err(store_error)?;
            return Ok(None);
        };
        tx.execute(
            "UPDATE fleet_queue
             SET state = 'leased', owner = ?2, lease_expires_at = ?3,
                 attempts = attempts + 1, updated_at = ?4
             WHERE id = ?1 AND state = 'queued'",
            params![id, owner, expires, now_unix.to_string()],
        )
        .map_err(store_error)?;
        let job = fetch_job(&tx, &id)?.ok_or_else(|| QueueError::NotFound(id.clone()))?;
        tx.commit().map_err(store_error)?;
        Ok(Some(job))
    }

    pub fn ack(&self, id: &str, owner: &str, now_unix: i64) -> Result<QueueJob, QueueError> {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(store_error)?;
        expire_leases(&tx, now_unix)?;
        if let Err(error) = ensure_held(&tx, id, owner) {
            tx.commit().map_err(store_error)?;
            return Err(error);
        }
        tx.execute(
            "UPDATE fleet_queue
             SET state = 'acked', owner = NULL, lease_expires_at = NULL, updated_at = ?2
             WHERE id = ?1",
            params![id, now_unix.to_string()],
        )
        .map_err(store_error)?;
        let job = fetch_job(&tx, id)?.ok_or_else(|| QueueError::NotFound(id.to_owned()))?;
        tx.commit().map_err(store_error)?;
        Ok(job)
    }

    pub fn nack(&self, id: &str, owner: &str, now_unix: i64) -> Result<QueueJob, QueueError> {
        let mut conn = self.connect()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(store_error)?;
        expire_leases(&tx, now_unix)?;
        if let Err(error) = ensure_held(&tx, id, owner) {
            tx.commit().map_err(store_error)?;
            return Err(error);
        }
        let job = fetch_job(&tx, id)?.ok_or_else(|| QueueError::NotFound(id.to_owned()))?;
        let next = if job.attempts >= job.max_attempts {
            QueueState::Dead
        } else {
            QueueState::Queued
        };
        tx.execute(
            "UPDATE fleet_queue
             SET state = ?2, owner = NULL, lease_expires_at = NULL, updated_at = ?3
             WHERE id = ?1",
            params![id, next.as_str(), now_unix.to_string()],
        )
        .map_err(store_error)?;
        let job = fetch_job(&tx, id)?.ok_or_else(|| QueueError::NotFound(id.to_owned()))?;
        tx.commit().map_err(store_error)?;
        Ok(job)
    }

    pub fn get(&self, id: &str) -> Result<Option<QueueJob>, QueueError> {
        let conn = self.connect()?;
        fetch_job(&conn, id)
    }

    pub fn list(&self) -> Result<Vec<QueueJob>, QueueError> {
        let conn = self.connect()?;
        let mut statement = conn
            .prepare(
                "SELECT id, task_id, payload, state, owner, lease_expires_at,
                        attempts, max_attempts
                 FROM fleet_queue ORDER BY created_at, id",
            )
            .map_err(store_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            })
            .map_err(store_error)?;
        let mut jobs = Vec::new();
        for row in rows {
            let (id, task_id, payload, state, owner, lease_expires_at, attempts, max_attempts) =
                row.map_err(store_error)?;
            jobs.push(QueueJob {
                id,
                task_id,
                payload,
                state: QueueState::parse(&state)?,
                owner,
                lease_expires_at,
                attempts: u32::try_from(attempts)
                    .map_err(|_| QueueError::Store(format!("invalid attempts {attempts}")))?,
                max_attempts: u32::try_from(max_attempts).map_err(|_| {
                    QueueError::Store(format!("invalid max_attempts {max_attempts}"))
                })?,
            });
        }
        Ok(jobs)
    }

    fn connect(&self) -> Result<Connection, QueueError> {
        Connection::open(&self.path).map_err(store_error)
    }
}

fn store_error(error: impl std::fmt::Display) -> QueueError {
    QueueError::Store(error.to_string())
}

/// Expire every overdue lease. Below the retry budget the job returns to the
/// queue; at or above it the job becomes explicitly dead.
fn expire_leases(tx: &rusqlite::Transaction<'_>, now_unix: i64) -> Result<(), QueueError> {
    let stamp = now_unix.to_string();
    tx.execute(
        "UPDATE fleet_queue
         SET state = CASE WHEN attempts >= max_attempts THEN 'dead' ELSE 'queued' END,
             owner = NULL, lease_expires_at = NULL, updated_at = ?1
         WHERE state = 'leased' AND lease_expires_at <= ?2",
        params![stamp, now_unix],
    )
    .map_err(store_error)?;
    Ok(())
}

fn ensure_held(tx: &rusqlite::Transaction<'_>, id: &str, owner: &str) -> Result<(), QueueError> {
    let job = fetch_job(tx, id)?.ok_or_else(|| QueueError::NotFound(id.to_owned()))?;
    if job.state != QueueState::Leased {
        return Err(QueueError::NotLeased {
            job_id: id.to_owned(),
            state: job.state,
        });
    }
    if job.owner.as_deref() != Some(owner) {
        return Err(QueueError::LeaseLost {
            job_id: id.to_owned(),
            owner: owner.to_owned(),
        });
    }
    Ok(())
}

fn fetch_job(conn: &Connection, id: &str) -> Result<Option<QueueJob>, QueueError> {
    conn.query_row(
        "SELECT id, task_id, payload, state, owner, lease_expires_at, attempts, max_attempts
         FROM fleet_queue WHERE id = ?1",
        [id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<i64>>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
            ))
        },
    )
    .optional()
    .map_err(store_error)?
    .map(
        |(id, task_id, payload, state, owner, lease_expires_at, attempts, max_attempts)| {
            Ok(QueueJob {
                id,
                task_id,
                payload,
                state: QueueState::parse(&state)?,
                owner,
                lease_expires_at,
                attempts: u32::try_from(attempts)
                    .map_err(|_| QueueError::Store(format!("invalid attempts {attempts}")))?,
                max_attempts: u32::try_from(max_attempts).map_err(|_| {
                    QueueError::Store(format!("invalid max_attempts {max_attempts}"))
                })?,
            })
        },
    )
    .transpose()
}
