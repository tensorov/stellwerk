//! RED specification: read the actual status and the status record conditionally.
//!
//! The status lives in a column. `tasks.status`, but reading it from one task was impossible:
//! The status fields do not have. `TaskSpec` — a loop through 12. `list_by_status` 5.
//! There are multiple ways. The recording is conditional because "read → check → record" leaves a gap where the task is changed by another performer.
//! Naturally, the task is changed by another performer.

use std::path::Path;
use std::sync::Arc;

use stellwerk_core::contract::{DataClass, TaskLimits, TaskSpec, TaskStatus};
use stellwerk_store::{SqliteStore, TaskStore};

fn spec(id: &str) -> TaskSpec {
    TaskSpec {
        id: id.to_owned(),
        goal: "Implement cmd_measure.".to_owned(),
        workspace_ref: "ws-stellwerk".to_owned(),
        model_ref: "qwen-local".to_owned(),
        packet: "Do exactly one thing.".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 2,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "cargo test -p stellwerk-core".to_owned(),
    }
}

fn store() -> Arc<SqliteStore> {
    // `:memory:` The base lives for exactly as long as the test needs.
    Arc::new(SqliteStore::open(Path::new(":memory:")).expect("store must open"))
}

/// `create` It puts `Draft`Then — a direct recording in the desired status.
async fn task_in(store: &SqliteStore, id: &str, status: TaskStatus) {
    store.create(spec(id)).await.expect("create must succeed");
    store
        .update_status(id, status)
        .await
        .expect("update_status must succeed");
}

#[tokio::test]
async fn status_of_returns_actual_stored_status() {
    let store = store();
    task_in(&store, "t-1", TaskStatus::Running).await;

    let status = store
        .status_of("t-1")
        .await
        .expect("status_of must succeed");
    assert_eq!(
        status,
        Some(TaskStatus::Running),
        "The read status must match the recorded one."
    );
}

#[tokio::test]
async fn status_of_unknown_id_is_none_not_default() {
    let store = store();

    let status = store
        .status_of("There is no such thing as.")
        .await
        .expect("status_of must succeed");
    assert_eq!(status, None, "A missing task must return None.");
    assert_ne!(
        status,
        Some(TaskStatus::Draft),
        "An absence should not appear as Draft."
    );
}

#[tokio::test]
async fn compare_and_set_fails_when_expected_state_is_stale() {
    let store = store();
    task_in(&store, "t-1", TaskStatus::Draft).await;

    let won = store
        .compare_and_set_status("t-1", TaskStatus::Running, TaskStatus::Done)
        .await
        .expect("compare_and_set_status must succeed");
    assert!(!won, "An outdated expected state must return false.");

    let after = store
        .status_of("t-1")
        .await
        .expect("status_of must succeed");
    assert_eq!(
        after,
        Some(TaskStatus::Draft),
        "An unsuccessful conditional record must keep the status unchanged."
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn exactly_one_of_two_compare_and_set_from_same_state_wins() {
    let store = store();
    task_in(&store, "t-1", TaskStatus::Draft).await;

    // Both transitions come from the same place. `Draft` for different purposes: `Mutex<Connection>`
    // they are serialized, and the order of the threads is irrelevant. `WHERE status = ?` — the order of the threads is not important.
    let mut handles = Vec::new();
    for next in [TaskStatus::Running, TaskStatus::Suspended] {
        let store = Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            store
                .compare_and_set_status("t-1", TaskStatus::Draft, next)
                .await
        }));
    }

    let mut winners = 0usize;
    for handle in handles {
        let won = handle
            .await
            .expect("A transition should not fail.")
            .expect("A transition should not be a storage error.");
        winners += usize::from(won);
    }
    assert_eq!(
        winners, 1,
        "Exactly one of the two transitions from one state must win."
    );
}
