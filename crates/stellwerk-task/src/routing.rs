//! E-05: one-approver routing for fleet `Ask` decisions.
//!
//! A task is bound to exactly one approver. Routing parks one request in that
//! approver's inbox; the hash is bound to one job and one task id, never
//! broadcast and never reused across tasks. Resolution requires the approver's
//! token (constant-time comparison) and the exact bound hash; a conflict or
//! missing approver is explicit, never an allow.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use stellwerk_core::contract::TaskStatus;
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{SqliteStore, TaskStore};
use thiserror::Error;

use crate::approval::{self, ApprovalEntry, Decision};
use crate::queue::QueueJob;

#[derive(Clone)]
pub struct Approver {
    id: String,
    inbox: PathBuf,
    token: Vec<u8>,
}

impl Approver {
    pub fn new(id: &str, inbox: PathBuf, token: Vec<u8>) -> Result<Self, RoutingError> {
        if id.trim().is_empty() {
            return Err(RoutingError::InvalidApprover("empty id"));
        }
        if inbox.as_os_str().is_empty() {
            return Err(RoutingError::InvalidApprover("empty inbox"));
        }
        if token.is_empty() {
            return Err(RoutingError::InvalidApprover("empty token"));
        }
        Ok(Self {
            id: id.to_owned(),
            inbox,
            token,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn inbox(&self) -> &Path {
        &self.inbox
    }

    pub fn token(&self) -> &[u8] {
        &self.token
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteOutcome {
    Routed {
        approver_id: String,
        request_hash: String,
    },
    PendingUnclassified {
        job_id: String,
        reason: String,
    },
}

#[derive(Debug, Error)]
pub enum RoutingError {
    #[error("invalid approver: {0}")]
    InvalidApprover(&'static str),
    #[error("task `{0}` already has a different approver")]
    ApproverAlreadyBound(String),
    #[error("job `{0}` is already routed to task `{1}`")]
    JobAlreadyRouted(String, String),
    #[error("job `{0}` has no parked approval")]
    NotRouted(String),
    #[error("approval caller is not authenticated for approver `{0}`")]
    Unauthenticated(String),
    #[error("request hash does not match the hash bound to job `{0}`")]
    HashMismatch(String),
    #[error("task `{0}` is not awaiting human validation")]
    NotAwaiting(String),
    #[error("approval park: {0}")]
    Approval(#[from] approval::ApprovalError),
    #[error("approval resolve: {0}")]
    Resolve(#[from] approval::ResolveError),
    #[error("routing store: {0}")]
    Store(#[from] stellwerk_store::StoreError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RouteRecord {
    task_id: String,
    approver_id: String,
    request_hash: String,
}

#[derive(Clone)]
pub struct FleetApprovalRouter {
    store: Arc<SqliteStore>,
    approvers: BTreeMap<String, Approver>,
    routes: Arc<Mutex<BTreeMap<String, RouteRecord>>>,
}

impl FleetApprovalRouter {
    pub fn new(store: Arc<SqliteStore>) -> Self {
        Self {
            store,
            approvers: BTreeMap::new(),
            routes: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    /// Bind exactly one approver to a task. Rebinding is refused rather than
    /// broadcasting an Ask to every registered approver.
    pub fn bind_approver(&mut self, task_id: &str, approver: Approver) -> Result<(), RoutingError> {
        if task_id.trim().is_empty() {
            return Err(RoutingError::InvalidApprover("empty task_id"));
        }
        if let Some(existing) = self.approvers.get(task_id) {
            if existing.id != approver.id {
                return Err(RoutingError::ApproverAlreadyBound(task_id.to_owned()));
            }
            return Ok(());
        }
        self.approvers.insert(task_id.to_owned(), approver);
        Ok(())
    }

    pub fn approver_for(&self, task_id: &str) -> Option<&Approver> {
        self.approvers.get(task_id)
    }

    /// Route an `Ask` for `job` to the task's single approver. Repeating the
    /// same call is idempotent and returns the original hash without writing a
    /// second inbox file. A missing approver parks nothing and returns an
    /// explicit `PendingUnclassified`, never an allow.
    pub async fn route_ask(
        &self,
        job: &QueueJob,
        tool: &str,
        risk: ToolRisk,
    ) -> Result<RouteOutcome, RoutingError> {
        if let Some(record) = self
            .routes
            .lock()
            .expect("routes mutex")
            .get(&job.id)
            .cloned()
        {
            if record.task_id != job.task_id {
                return Err(RoutingError::JobAlreadyRouted(
                    job.id.clone(),
                    record.task_id.clone(),
                ));
            }
            return Ok(RouteOutcome::Routed {
                approver_id: record.approver_id,
                request_hash: record.request_hash,
            });
        }
        let Some(approver) = self.approvers.get(&job.task_id).cloned() else {
            return Ok(RouteOutcome::PendingUnclassified {
                job_id: job.id.clone(),
                reason: "missing_approver".to_owned(),
            });
        };
        if self.store.status_of(&job.task_id).await? != Some(TaskStatus::AwaitingHumanValidation) {
            return Err(RoutingError::NotAwaiting(job.task_id.clone()));
        }
        let run_id = route_run_id(&job.id);
        let request = approval::request(&run_id, &job.task_id, tool, risk);
        let mut routes = self.routes.lock().expect("routes mutex");
        if let Some(record) = routes.get(&job.id) {
            return Ok(RouteOutcome::Routed {
                approver_id: record.approver_id.clone(),
                request_hash: record.request_hash.clone(),
            });
        }
        let request_hash = approval::park(&request, &approver.inbox)?;
        routes.insert(
            job.id.clone(),
            RouteRecord {
                task_id: job.task_id.clone(),
                approver_id: approver.id.clone(),
                request_hash: request_hash.clone(),
            },
        );
        Ok(RouteOutcome::Routed {
            approver_id: approver.id,
            request_hash,
        })
    }

    /// Resolve a parked fleet approval after checking the approver token and
    /// the exact job-bound request hash. A mismatched hash is a conflict, not
    /// a retry, and an unauthenticated caller changes nothing.
    pub async fn resolve_authenticated(
        &self,
        job_id: &str,
        request_hash: &str,
        decision: Decision,
        caller_token: &[u8],
    ) -> Result<ApprovalEntry, RoutingError> {
        let record = self
            .routes
            .lock()
            .expect("routes mutex")
            .get(job_id)
            .cloned()
            .ok_or_else(|| RoutingError::NotRouted(job_id.to_owned()))?;
        let approver = self
            .approvers
            .get(&record.task_id)
            .ok_or_else(|| RoutingError::NotRouted(job_id.to_owned()))?;
        if !constant_time_eq(&approver.token, caller_token) {
            return Err(RoutingError::Unauthenticated(approver.id.clone()));
        }
        if record.request_hash != request_hash {
            return Err(RoutingError::HashMismatch(job_id.to_owned()));
        }
        Ok(approval::resolve(&*self.store, &approver.inbox, request_hash, decision).await?)
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left_byte, right_byte) in left.iter().zip(right) {
        difference |= left_byte ^ right_byte;
    }
    difference == 0
}

fn route_run_id(job_id: &str) -> String {
    let digest = Sha256::digest(job_id.as_bytes());
    let hex: String = digest
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    format!("fleet-{hex}")
}
