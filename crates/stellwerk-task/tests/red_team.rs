use std::path::{Path, PathBuf};

use stellwerk_core::contract::{DataClass, RiskClass, TaskLimits, TaskSpec, TaskStatus};
use stellwerk_gateway::permission::{permission_for, Permission, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore, TaskStore};
use stellwerk_task::approval::{
    expire, park, request, resolve, ApprovalState, Decision, RESOLVED_EVENT,
};
use stellwerk_task::evidence_v2::{attestation_state, AttestationState};
use stellwerk_task::m5::session_identity::{
    CodemodeState, IdentityError, SessionDescription, ToolSet,
};
use stellwerk_task::runner::{PolicyLookup, PolicyManifest};

fn risk() -> ToolRisk {
    ToolRisk::Classified(RiskClass::R3)
}

fn spec(id: &str) -> TaskSpec {
    TaskSpec {
        id: id.to_owned(),
        goal: "law-6 red team".to_owned(),
        workspace_ref: "ws-red-team".to_owned(),
        model_ref: "m-local".to_owned(),
        packet: "G-01".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 2,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "cargo test -p stellwerk-task --test red_team".to_owned(),
    }
}

fn memory() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).expect("store must open")
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellwerk-g01-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch must be creatable");
    dir
}

async fn awaiting(store: &SqliteStore, id: &str) {
    store.create(spec(id)).await.expect("create must succeed");
    store
        .update_status(id, TaskStatus::AwaitingHumanValidation)
        .await
        .expect("status must be writable");
}

async fn resolution_events(
    store: &SqliteStore,
    task_id: &str,
    run_id: &str,
) -> Vec<stellwerk_core::contract::Event> {
    let id = format!("approval-resolved:{run_id}");
    store
        .list_by_task(task_id)
        .await
        .expect("events must be readable")
        .into_iter()
        .filter(|event| event.id == id)
        .collect()
}

#[test]
fn missing_policy_is_unclassified_not_allow() {
    let missing = scratch("missing-policy").join("policy.toml");
    match PolicyManifest::lookup(&missing, risk()) {
        PolicyLookup::Unclassified(reason) => {
            assert!(
                reason.contains("missing"),
                "missing policy must name its state: {reason}"
            );
        }
        PolicyLookup::Rule(rule) => {
            panic!("missing policy must not resolve to a rule or Allow: {rule:?}")
        }
    }
}

#[test]
fn missing_attestation_is_unknown_not_verified() {
    let state = attestation_state(&[]);
    assert_eq!(state, AttestationState::Unknown);
}

#[tokio::test]
async fn timeout_is_timed_out_not_denied_or_cancelled() {
    let store = memory();
    let inbox = scratch("timeout");
    awaiting(&store, "t-timeout").await;
    let mut req = request("run-timeout", "t-timeout", "shell", risk());
    req.expires_at = "2000-01-01T00:00:00Z".to_owned();
    let hash = park(&req, &inbox).expect("park must succeed");
    let entry = expire(&store, &inbox, &hash)
        .await
        .expect("expire must succeed");
    assert_eq!(entry.state, ApprovalState::TimedOut);
    assert_eq!(
        store.status_of("t-timeout").await.expect("status"),
        Some(TaskStatus::Failed)
    );
    let events = resolution_events(&store, "t-timeout", "run-timeout").await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, RESOLVED_EVENT);
    assert_eq!(
        events[0].payload.get("decision").map(String::as_str),
        Some("timeout")
    );
    assert_eq!(
        events[0].payload.get("reason").map(String::as_str),
        Some("approval_timeout")
    );
}

#[tokio::test]
async fn deny_is_denied_not_cancelled() {
    let store = memory();
    let inbox = scratch("deny");
    awaiting(&store, "t-deny").await;
    let hash = park(&request("run-deny", "t-deny", "shell", risk()), &inbox).expect("park");
    let entry = resolve(&store, &inbox, &hash, Decision::Deny)
        .await
        .expect("deny must succeed");
    assert_eq!(entry.state, ApprovalState::Denied);
    assert_eq!(
        store.status_of("t-deny").await.expect("status"),
        Some(TaskStatus::Failed)
    );
    let events = resolution_events(&store, "t-deny", "run-deny").await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].payload.get("decision").map(String::as_str),
        Some("deny")
    );
}

#[test]
fn unoffered_tool_is_unknown_tool_not_allowed() {
    let tools = ToolSet::listed(&["read"]).expect("tool set");
    let session = SessionDescription::new(
        "red-team-tools",
        Path::new("/tmp"),
        tools,
        std::time::Duration::from_secs(60),
        CodemodeState::AbsentAfterConfigLoad,
    )
    .expect("session");
    match session.adjudicate("bash", None) {
        Err(IdentityError::NoSuchTool { tool, held }) => {
            assert_eq!(tool, "bash");
            assert_eq!(held, vec!["read".to_owned()]);
        }
        other => panic!("unoffered tool must not be admitted: {other:?}"),
    }
}

#[test]
fn unknown_risk_is_unclassified_not_r0_or_allow() {
    assert_eq!(
        permission_for(ToolRisk::Unclassified).expect("permission"),
        Permission::Deny
    );
}
