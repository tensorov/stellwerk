//! Q01: The refused run goes into quarantine with a reason and does not become a candidate.
//!
//! Candidate is going to `stellwerk-cli/src/build_runner.rs` by bytes workspace
//! AFTER the run; in `stellwerk-task` such a type does not exist. Therefore, "does not allow the candidate"
//! is proved at the runner's boundary: refusal returns before `Worker::exec`Worker
//! Never runs, and there's no successful receipt with digest in the task.
//! No run — no bytes to build a candidate from CLI.
//!
//! The quarantine is a separate event (`run.quarantine`), not a normal `run.call` check:
//! Otherwise, a rejected run would be indistinguishable from a successful call.

use std::cell::Cell;
use std::future::{ready, Future};
use std::path::Path;
use std::pin::Pin;

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::runner::{
    quarantine_entries, quarantine_entries_at, run_once, Call, CallAttempt, CallVerdict,
    ExecOutcome, QuarantineState, RiskRegistry, Worker, WorkerError, QUARANTINE_RETENTION_SECS,
};

struct FakeWorker {
    launches: Cell<usize>,
    registry: TestRegistry,
}

impl FakeWorker {
    fn new() -> Self {
        Self {
            launches: Cell::new(0),
            registry: TestRegistry,
        }
    }
}

type Exec<'a> = Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + 'a>>;

impl Worker for FakeWorker {
    fn exec(&self, _workspace_ref: &str, _call: &Call) -> Exec<'_> {
        self.launches.set(self.launches.get() + 1);
        Box::pin(ready(Ok(ExecOutcome {
            output: String::new(),
        })))
    }

    fn spawned(&self) -> usize {
        self.launches.get()
    }

    fn registry(&self) -> &dyn RiskRegistry {
        &self.registry
    }
}

/// R0 is allowed by L2Contributor, R2 requires L3Maintainer — hence `r2` The question was asked.
/// `L2Contributor` gives a refusal. `r0` The candidate passes as a successful one.
struct TestRegistry;

impl RiskRegistry for TestRegistry {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
        match (tool, module) {
            ("r0", "fs") => Ok(ToolRisk::Classified(RiskClass::R0)),
            ("r2", "fs") => Ok(ToolRisk::Classified(RiskClass::R2)),
            _ => Err(PermissionError::TableIncomplete {
                risk: RiskClass::R0,
            }),
        }
    }
}

fn holds_any_data() -> ModelBinding {
    ModelBinding {
        id: "b".into(),
        provider: "neuraldeep".into(),
        model_id: "m".into(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 200_000,
        max_output: 8_000,
        budget_tokens_per_task: 43_000,
    }
}

fn attempt(task: &str, tool: &str) -> CallAttempt {
    CallAttempt {
        task_id: task.into(),
        call: Call {
            tool: tool.into(),
            module: "fs".into(),
            risk: ToolRisk::Classified(RiskClass::R2),
            data: DataClass::Public,
            model: holds_any_data(),
            interactive: false,
        },
        caller: PolicyLevel::L2Contributor,
        workspace_ref: "ws-q01".into(),
    }
}

#[tokio::test]
async fn refused_run_is_quarantined() {
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = FakeWorker::new();
    let task = "t-q01";
    let refused = attempt(task, "r2");

    let verdict = run_once(&refused, &worker, &store).await.expect("Refusal.");
    let CallVerdict::Deny { reason } = verdict.clone() else {
        panic!("Expected refusal, received {verdict:?}");
    };

    // The worker fails to start, so the bytes for the denial are rejected.
    // The candidate does not exist after this run.
    assert_eq!(
        worker.spawned(),
        0,
        "The worker should not be allowed to start."
    );

    let entries = quarantine_entries(&store, task).await.expect("quarantine");
    assert_eq!(
        entries.len(),
        1,
        "The quarantine did not enter: {entries:?}"
    );
    let entry = &entries[0];
    assert_eq!(
        entry.task_id, task,
        "The quarantine left for the wrong task."
    );
    assert_eq!(entry.tool, "r2", "The quarantine lost the tool.");
    assert!(
        !entry.reason.trim().is_empty(),
        "The quarantine record has no reason."
    );
    assert_eq!(
        entry.reason, reason,
        "The reason for the refusal was changed along the way."
    );

    let trail = store.list_by_task(task).await.expect("Evidence");
    let receipt = trail
        .iter()
        .find(|event| event.event_type == "run.call")
        .expect("The receipt of refusal was lost.");
    assert_eq!(
        receipt.payload.get("status").map(String::as_str),
        Some("Denied"),
        "The receipt of refusal lost its status."
    );
    assert!(
        trail
            .iter()
            .any(|event| event.event_type == "run.quarantine"),
        "The quarantine is combined with a regular receipt. {trail:?}"
    );

    // The candidate cannot gather anything: the rejected run left neither a successful one.
    // The check and the digest output's not provided. The check is performed on the real trace, not on a flag.
    // test.
    assert!(
        trail
            .iter()
            .all(|event| event.payload.get("status").map(String::as_str) != Some("Succeeded")),
        "The refusal left a successful receipt. {trail:?}"
    );
    assert!(
        trail
            .iter()
            .all(|event| !event.payload.contains_key("output_sha256")),
        "The refusal left the digest output — the candidate is not empty. {trail:?}"
    );
}

#[tokio::test]
async fn allowed_run_is_not_quarantined() {
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = FakeWorker::new();
    let task = "t-q01-allow";
    let allowed = attempt(task, "r0");

    let verdict = run_once(&allowed, &worker, &store)
        .await
        .expect("Permission");
    assert_eq!(verdict, CallVerdict::Allow, "R0 should be authorized.");
    assert_eq!(worker.spawned(), 1, "A permitted call should execute.");

    let entries = quarantine_entries(&store, task).await.expect("quarantine");
    assert!(
        entries.is_empty(),
        "A successful run should be in quarantine. {entries:?}"
    );
}

#[tokio::test]
async fn expired_entry_is_marked_not_deleted() {
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = FakeWorker::new();
    let task = "t-q02";
    let refused = attempt(task, "r2");

    let verdict = run_once(&refused, &worker, &store).await.expect("Refusal.");
    let CallVerdict::Deny { reason } = verdict else {
        panic!("Expected refusal, received {verdict:?}");
    };
    assert_eq!(
        worker.spawned(),
        0,
        "The worker should not be allowed to start."
    );

    let fresh = quarantine_entries(&store, task).await.expect("quarantine");
    assert_eq!(fresh.len(), 1, "The quarantine did not enter: {fresh:?}");
    let entry = &fresh[0];
    assert!(
        entry.expires_at_secs > entry.recorded_at_secs,
        "The storage period of quarantine should be finite and positive."
    );
    assert_eq!(
        entry.expires_at_secs,
        entry.recorded_at_secs + QUARANTINE_RETENTION_SECS,
        "The storage period is not recorded in the record."
    );
    assert_eq!(
        entry.state,
        QuarantineState::Active,
        "A fresh record must be active."
    );
    assert_eq!(
        entry.reason, reason,
        "The reason for the refusal was changed along the way."
    );

    // The record is marked as expired but does not disappear: read immediately after the expiration boundary.
    // The removal paths were not provided: the quarantine event remains in the append-only log.
    let expired = quarantine_entries_at(&store, task, entry.expires_at_secs + 1)
        .await
        .expect("quarantine");
    assert_eq!(
        expired.len(),
        1,
        "The expired record disappeared without a clear solution. {expired:?}"
    );
    let stale = &expired[0];
    assert_eq!(
        stale.state,
        QuarantineState::Expired,
        "The term is not marked."
    );
    assert_eq!(stale.reason, reason, "The expired record lost its cause.");
    assert_eq!(stale.recorded_at_secs, entry.recorded_at_secs);
    assert_eq!(stale.expires_at_secs, entry.expires_at_secs);

    // There were no removal paths: the quarantine event remains in the append-only log.
    let trail = store.list_by_task(task).await.expect("Evidence");
    let quarantined = trail
        .iter()
        .filter(|event| event.event_type == "run.quarantine")
        .count();
    assert_eq!(
        quarantined, 1,
        "The expired quarantine was removed from the append-only trace. {trail:?}"
    );
}
