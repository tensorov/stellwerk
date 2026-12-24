//! RED specification: CRUD tasks.
//!
//! The path is fully checked: create → get → update_status → list_by_status.
//! The connection is not about "each method is correct", but about the life cycle of a task.
//! It is saved and visible in the selection: without this, federation cannot find or build a queue.
//! Opening the database by itself must work: migrations are applied at first connection. This test is already a proof that the scheme is created, not just described in files.

use std::path::Path;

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

fn store() -> SqliteStore {
    // `:memory:` The base lives for exactly as long as the test needs.
    SqliteStore::open(Path::new(":memory:"))
        .expect("the store must open: migrations must be applied.")
}

#[tokio::test]
async fn create_then_get_returns_the_same_spec() {
    let store = store();
    let created = store
        .create(spec("t-1"))
        .await
        .expect("create must succeed");
    assert_eq!(created.id, "t-1");

    let loaded = store.get("t-1").await.expect("get must succeed");
    assert_eq!(
        loaded,
        Some(spec("t-1")),
        "the specification must pass the roundtrip."
    );
}

#[tokio::test]
async fn get_unknown_id_is_none_not_error() {
    let store = store();
    assert_eq!(
        store
            .get("There is no such thing as.")
            .await
            .expect("get must succeed"),
        None
    );
}

#[tokio::test]
async fn update_status_changes_state_and_is_visible_in_listing() {
    let store = store();
    store
        .create(spec("t-1"))
        .await
        .expect("create must succeed");

    let updated = store
        .update_status("t-1", TaskStatus::Running)
        .await
        .expect("update must succeed");
    // TaskSpec does not carry a status: status is a column in the table, not a type field.
    // The check status is done via a query below, and update_status must return
    // the actual specification.
    assert_eq!(updated.id, "t-1");

    let running = store
        .list_by_status(TaskStatus::Running)
        .await
        .expect("list must succeed");
    assert_eq!(
        running.len(),
        1,
        "the task must appear in the selection by status."
    );
    assert_eq!(running[0].id, "t-1");

    let drafts = store
        .list_by_status(TaskStatus::Draft)
        .await
        .expect("list must succeed");
    assert!(drafts.is_empty(), "the old selection must be empty.");
}

#[tokio::test]
async fn update_status_of_unknown_task_is_not_found() {
    let store = store();
    let err = store
        .update_status("There is no such thing as.", TaskStatus::Running)
        .await
        .expect_err("an update of an nonexistent task must be an error.");
    assert!(
        matches!(err, stellwerk_store::StoreError::NotFound(_)),
        "received: {err:?}"
    );
}

#[tokio::test]
async fn list_by_workspace_groups_tasks_of_one_workspace() {
    let store = store();
    let mut a = spec("t-1");
    let mut b = spec("t-2");
    let mut c = spec("t-3");
    a.workspace_ref = "ws-a".to_owned();
    b.workspace_ref = "ws-a".to_owned();
    c.workspace_ref = "ws-b".to_owned();
    store.create(a).await.expect("create a");
    store.create(b).await.expect("create b");
    store.create(c).await.expect("create c");

    let for_a = store
        .list_by_workspace("ws-a")
        .await
        .expect("list must succeed");
    assert_eq!(for_a.len(), 2, "there are exactly two tasks in ws-a.");
    let for_b = store
        .list_by_workspace("ws-b")
        .await
        .expect("list must succeed");
    assert_eq!(for_b.len(), 1);
}

#[tokio::test]
async fn create_twice_does_not_silently_overwrite() {
    let store = store();
    store.create(spec("t-1")).await.expect("first create");
    let mut other = spec("t-1");
    other.goal = "Another goal.".to_owned();
    let res = store.create(other).await;
    assert!(
        res.is_err(),
        "The create with the same ID must be a conflict, not a silent overwrite."
    );
}

/// Opening the database by itself must work: migrations are applied at first connection. This test is already a proof that the scheme is created, not just described in files.
/// This test is already a proof that the scheme is created, not just described in files.
/// This test is already a proof that the scheme is created, not just described in files.
#[tokio::test]
async fn open_applies_migrations_without_error() {
    let store = store();
    drop(store);
}
