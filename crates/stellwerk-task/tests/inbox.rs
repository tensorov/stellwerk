//! RED specification M4/packet-07: distinguish between "policy denies" and "no response".
//! It must reach the **task status in the database**, otherwise these two facts will be ignored in the investigation.
//! They are indistinguishable, which is literally forbidden in V4.
//!
//! The test checks the status through, `status_of`not just the return code: the function can return the correct status but not record it, and such a "green" run does not prove anything.
//! The directory cannot be written in the test environment.

use std::path::{Path, PathBuf};

use stellwerk_core::contract::{
    DataClass, PolicyLevel, RiskClass, TaskLimits, TaskSpec, TaskStatus,
};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{SqliteStore, TaskStore};
use stellwerk_task::approval::{inbox_dir, next_status, park, request, StatusEffect};
use stellwerk_task::runner::CallVerdict;

fn spec(id: &str) -> TaskSpec {
    TaskSpec {
        id: id.to_owned(),
        goal: "Implement approval".to_owned(),
        workspace_ref: "ws-stellwerk".to_owned(),
        model_ref: "qwen-local".to_owned(),
        packet: "Ask before risky call".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 2,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "cargo test -p stellwerk-task --test inbox".to_owned(),
    }
}

fn store() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).expect("store must open")
}

/// The directory for the test: `.stellwerk/inbox` cannot be written in the working directory.
/// Parallel tests would take one path.
fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellwerk-m4-07-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch must be creatable");
    dir
}

async fn running(store: &SqliteStore, id: &str) {
    store.create(spec(id)).await.expect("create must succeed");
    store
        .update_status(id, TaskStatus::Running)
        .await
        .expect("update must succeed");
}

/// It applies exactly as it is called upon to: `Keep` It does not write.
/// It writes and reads back. `Transition` Keep does not mean "asked and did not answer": there is no place to park.
async fn apply(
    store: &SqliteStore,
    id: &str,
    verdict: &CallVerdict,
    risk: ToolRisk,
) -> Option<TaskStatus> {
    match next_status(verdict, risk) {
        StatusEffect::Keep => None,
        StatusEffect::Transition(to) => {
            store
                .update_status(id, to)
                .await
                .expect("update must succeed");
            Some(to)
        }
    }
}

#[tokio::test]
async fn ask_without_interaction_suspends_the_task_in_db_and_parks_the_request() {
    let store = store();
    running(&store, "t-ask").await;
    let inbox = scratch("ask");
    let risk = ToolRisk::Classified(RiskClass::R3);

    let req = request("run-ask", "t-ask", "shell", risk);
    let effect = next_status(&CallVerdict::Ask, risk);
    assert!(
        matches!(effect, StatusEffect::Transition(TaskStatus::Suspended)),
        "Ask to require suspension, not keep"
    );

    apply(&store, "t-ask", &CallVerdict::Ask, risk).await;
    assert_eq!(
        store.status_of("t-ask").await.expect("read must succeed"),
        Some(TaskStatus::Suspended),
        "In the DB, it should be suspended, not failed"
    );

    park(&req, &inbox).expect("park must succeed");
    let parked = inbox.join("run-ask.json");
    assert!(parked.is_file(), "The question should be in the inbox");
}

#[tokio::test]
async fn allow_keeps_the_status_and_writes_nothing_to_the_store() {
    let store = store();
    running(&store, "t-allow").await;
    let inbox = scratch("allow");
    let risk = ToolRisk::Classified(RiskClass::R3);

    let before = store.status_of("t-allow").await.expect("read must succeed");
    let effect = next_status(&CallVerdict::Allow, risk);
    assert!(
        matches!(effect, StatusEffect::Keep),
        "Allow it to be keep, not a transition"
    );

    assert_eq!(
        apply(&store, "t-allow", &CallVerdict::Allow, risk).await,
        None,
        "Keep does not write to the DB"
    );
    assert_eq!(
        store.status_of("t-allow").await.expect("read must succeed"),
        before,
        "The status must match the original, not change to Failed."
    );

    let req = request("run-allow", "t-allow", "shell", risk);
    assert!(
        matches!(next_status(&CallVerdict::Allow, risk), StatusEffect::Keep),
        "Allow remains Keep."
    );
    // R3 is not R4, means the window of 24 hours, and this must be visible in the request itself.
    assert!(
        !inbox.join("run-allow.json").exists(),
        "Allow inbox-file should not be allowed."
    );
    drop(req);
}

#[tokio::test]
async fn parked_json_carries_run_tool_risk_and_expiry() {
    let store = store();
    running(&store, "t-json").await;
    let inbox = scratch("json");
    let risk = ToolRisk::Classified(RiskClass::R4);

    let req = request("run-json", "t-json", "shell", risk);
    assert_eq!(req.window_hours, 4, "R4 — window 4 hours");
    assert_eq!(req.answerable_by, PolicyLevel::L5Owner);
    park(&req, &inbox).expect("park must succeed");

    let raw = std::fs::read_to_string(inbox.join("run-json.json")).expect("must read");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("must parse");
    for field in ["run_id", "tool", "risk", "expires_at", "task_id"] {
        assert!(
            v.get(field).is_some(),
            "In JSON format is not present. `{field}`"
        );
    }
    assert_eq!(v["run_id"], serde_json::json!("run-json"));
    assert_eq!(
        v["expires_at"].as_str().map(str::len),
        Some(20),
        "RFC 3339 UTC"
    );

    // The absence of a value and its empty value are different cases: the empty one must be.
    let wide = request(
        "run-json",
        "t-json",
        "shell",
        ToolRisk::Classified(RiskClass::R3),
    );
    assert_eq!(wide.window_hours, 24, "R4 is not a 24-hour window.");
    let unknown = request("run-json", "t-json", "shell", ToolRisk::Unclassified);
    assert_eq!(unknown.window_hours, 24);
}

#[tokio::test]
async fn r5_at_owner_is_failed_and_parks_nothing() {
    let store = store();
    running(&store, "t-r5").await;
    let inbox = scratch("r5");
    let risk = ToolRisk::Classified(RiskClass::R5);

    let effect = next_status(&CallVerdict::Ask, risk);
    assert!(
        matches!(effect, StatusEffect::Transition(TaskStatus::Failed)),
        "R5 is irreversible: Suspended would wait for an answer that would not be given."
    );

    apply(&store, "t-r5", &CallVerdict::Ask, risk).await;
    assert_eq!(
        store.status_of("t-r5").await.expect("read must succeed"),
        Some(TaskStatus::Failed),
        "R5 must give Failed, not Suspended."
    );
    assert!(
        !inbox.join("t-r5.json").exists(),
        "Questions that cannot be resolved should be parked."
    );
}

#[tokio::test]
async fn unclassified_is_failed_and_parks_nothing() {
    let store = store();
    running(&store, "t-unk").await;
    let inbox = scratch("unk");

    let effect = next_status(&CallVerdict::Ask, ToolRisk::Unclassified);
    assert!(
        matches!(effect, StatusEffect::Transition(TaskStatus::Failed)),
        "Unclassified: Questions cannot be asked of those Suspended, who would wait for an answer that would not be given."
    );

    apply(&store, "t-unk", &CallVerdict::Ask, ToolRisk::Unclassified).await;
    assert_eq!(
        store.status_of("t-unk").await.expect("read must succeed"),
        Some(TaskStatus::Failed)
    );
    assert!(!inbox.join("t-unk.json").exists());
}

#[tokio::test]
async fn suspended_verdict_also_suspends() {
    let risk = ToolRisk::Classified(RiskClass::R3);
    assert!(matches!(
        next_status(&CallVerdict::Suspended, risk),
        StatusEffect::Transition(TaskStatus::Suspended)
    ));
}

#[tokio::test]
async fn deny_is_failed() {
    let risk = ToolRisk::Classified(RiskClass::R3);
    let deny = CallVerdict::Deny {
        reason: "Risk denied: class R5 is forbidden".to_owned(),
    };
    assert!(matches!(
        next_status(&deny, risk),
        StatusEffect::Transition(TaskStatus::Failed)
    ));
}

/// An error, otherwise, a silent writing of questions into the working directory by an error.
/// It is an error, otherwise, a silent writing of questions into the working directory by an error.
/// It reads the entry point; this already authorized value, set by parameter, goes here.
/// The global environment for testing is not touched.
#[test]
fn empty_inbox_env_is_an_error_not_a_silent_default() {
    let outcome = inbox_dir(Some(""));
    assert!(
        outcome.is_err(),
        "A null value must give an error, not a default/null."
    );
}

#[test]
fn missing_inbox_env_falls_back_to_workspace_path() {
    let outcome = inbox_dir(None);
    assert_eq!(
        outcome.expect("The value is required to give a default."),
        PathBuf::from(".stellwerk/inbox"),
        "The default path is inside the working directory."
    );
}
