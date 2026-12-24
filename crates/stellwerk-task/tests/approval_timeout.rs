//! C-03 specification: `expire` — terminal denial due to overdue question.

use std::path::{Path, PathBuf};

use stellwerk_core::contract::{DataClass, Event, EventSource, TaskLimits, TaskSpec, TaskStatus};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{EventStore, SqliteStore, TaskStore};
use stellwerk_task::approval::{
    expire, list_requests, park, request, resolve, ApprovalState, Decision, ResolveError,
    RESOLVED_EVENT,
};

fn spec(id: &str) -> TaskSpec {
    TaskSpec {
        id: id.to_owned(),
        goal: "approval timeout".to_owned(),
        workspace_ref: "ws-c01".to_owned(),
        model_ref: "m-local".to_owned(),
        packet: "C-03".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 2,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "cargo test -p stellwerk-task --test approval_timeout".to_owned(),
    }
}

fn memory() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).expect("store must open")
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellwerk-c03-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch must be creatable");
    dir
}

fn risk() -> ToolRisk {
    ToolRisk::Classified(stellwerk_core::contract::RiskClass::R3)
}

async fn awaiting(store: &SqliteStore, id: &str) {
    store.create(spec(id)).await.expect("create must succeed");
    store
        .update_status(id, TaskStatus::AwaitingHumanValidation)
        .await
        .expect("status must be writable");
}

/// Park the question with a fixed timeout. `expires_at` Returns (hash, run_id, task_id).
fn park_with_expiry(inbox: &Path, run: &str, task: &str, expires_at: &str) -> String {
    let mut req = request(run, task, "shell", risk());
    req.expires_at = expires_at.to_owned();
    park(&req, inbox).expect("park must succeed")
}

async fn resolution_events(store: &SqliteStore, task_id: &str, run_id: &str) -> Vec<Event> {
    let id = format!("approval-resolved:{run_id}");
    store
        .list_by_task(task_id)
        .await
        .expect("events must be readable")
        .into_iter()
        .filter(|event| event.id == id)
        .collect()
}

fn all_decisions(events: &[Event]) -> Vec<&str> {
    events
        .iter()
        .flat_map(|event| event.payload.get("decision").map(|d| d.as_str()))
        .collect()
}

#[tokio::test]
async fn expired_request_times_out_and_fails_task() {
    let store = memory();
    let inbox = scratch("c03-expired");
    awaiting(&store, "t-exp").await;
    let hash = park_with_expiry(&inbox, "run-exp", "t-exp", "2000-01-01T00:00:00Z");
    let entry = expire(&store, &inbox, &hash)
        .await
        .expect("expire must succeed");
    assert_eq!(entry.state, ApprovalState::TimedOut);
    assert_eq!(entry.state.label(), "timed_out");
    assert_eq!(
        store.status_of("t-exp").await.expect("status"),
        Some(TaskStatus::Failed)
    );
    let events = resolution_events(&store, "t-exp", "run-exp").await;
    assert_eq!(events.len(), 1, "timeout must append exactly one event");
    let event = &events[0];
    assert_eq!(event.id, "approval-resolved:run-exp");
    assert_eq!(event.event_type, RESOLVED_EVENT);
    assert_eq!(event.source, EventSource::Manual);
    assert_eq!(event.actor, "human");
    assert_eq!(
        event.payload.get("decision").map(String::as_str),
        Some("timeout")
    );
    assert_eq!(
        event.payload.get("reason").map(String::as_str),
        Some("approval_timeout")
    );
    assert_eq!(
        event.payload.get("task_id").map(String::as_str),
        Some("t-exp")
    );
    assert_eq!(
        event.payload.get("run_id").map(String::as_str),
        Some("run-exp")
    );
    assert_eq!(
        event.payload.get("request_hash").map(String::as_str),
        Some(hash.as_str())
    );
    for decision in all_decisions(&events) {
        assert_ne!(decision, "deny", "timeout is not a deny: {decision}");
        assert_ne!(
            decision, "cancelled",
            "timeout is not cancelled: {decision}"
        );
    }
}

#[tokio::test]
async fn expire_is_idempotent_for_timeout() {
    let store = memory();
    let inbox = scratch("c03-idem");
    awaiting(&store, "t-idem").await;
    let hash = park_with_expiry(&inbox, "run-idem", "t-idem", "2000-01-01T00:00:00Z");
    let first = expire(&store, &inbox, &hash)
        .await
        .expect("first expire must succeed");
    assert_eq!(first.state, ApprovalState::TimedOut);
    let second = expire(&store, &inbox, &hash)
        .await
        .expect("second expire must succeed");
    assert_eq!(second.state, ApprovalState::TimedOut);
    let events = resolution_events(&store, "t-idem", "run-idem").await;
    assert_eq!(events.len(), 1, "idempotent expire must not append");
}

#[tokio::test]
async fn expire_before_deadline_is_not_expired() {
    let store = memory();
    let inbox = scratch("c03-notyet");
    awaiting(&store, "t-notyet").await;
    let hash = park(&request("run-notyet", "t-notyet", "shell", risk()), &inbox)
        .expect("park must succeed");
    let outcome = expire(&store, &inbox, &hash).await;
    match outcome {
        Err(ResolveError::NotExpired { expires_at }) => {
            assert_eq!(expires_at.len(), 20, "expires_at must be the stored string");
        }
        other => panic!("expire must fail with NotExpired, got {other:?}"),
    }
    assert_eq!(
        store.status_of("t-notyet").await.expect("status"),
        Some(TaskStatus::AwaitingHumanValidation)
    );
    assert!(resolution_events(&store, "t-notyet", "run-notyet")
        .await
        .is_empty());
}

#[tokio::test]
async fn list_requests_shows_timed_out_for_expired_and_pending_for_unexpired() {
    let store = memory();
    let inbox = scratch("c03-list");
    awaiting(&store, "t-list-exp").await;
    awaiting(&store, "t-list-pend").await;
    park_with_expiry(&inbox, "run-list-exp", "t-list-exp", "2000-01-01T00:00:00Z");
    park(
        &request("run-list-pend", "t-list-pend", "shell", risk()),
        &inbox,
    )
    .expect("park must succeed");
    let entries = list_requests(&store, &inbox)
        .await
        .expect("list must succeed");
    assert_eq!(entries.len(), 2);
    let by_run = |run: &str| entries.iter().find(|e| e.run_id == run).expect("entry");
    assert_eq!(by_run("run-list-exp").state, ApprovalState::TimedOut);
    assert_eq!(by_run("run-list-exp").state.label(), "timed_out");
    assert_eq!(by_run("run-list-pend").state, ApprovalState::Pending);
}

#[tokio::test]
async fn expire_on_already_allowed_request_is_already_resolved() {
    let store = memory();
    let inbox = scratch("c03-allowed");
    awaiting(&store, "t-allowed").await;
    let hash = park(
        &request("run-allowed", "t-allowed", "shell", risk()),
        &inbox,
    )
    .expect("park must succeed");
    resolve(&store, &inbox, &hash, Decision::Allow)
        .await
        .expect("allow must succeed");
    let outcome = expire(&store, &inbox, &hash).await;
    assert!(
        matches!(outcome, Err(ResolveError::AlreadyResolved { .. })),
        "expire on allowed request must be AlreadyResolved"
    );
    assert_eq!(
        store.status_of("t-allowed").await.expect("status"),
        Some(TaskStatus::HumanValidated)
    );
    let events = resolution_events(&store, "t-allowed", "run-allowed").await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].payload.get("decision").map(String::as_str),
        Some("allow")
    );
}
