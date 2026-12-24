//! RED specification: the status of a task must be passed through predicates of the contract.
//!
//! Forbidden transition must be rejected, and allowed one to proceed to.
//! Storage: `advance`, returned `Planned` and unchanged, would have performed half the work and would have looked good.
//! Import through the public API of the key, not through
//!
//! Five scenarios — predicates `TaskStatus::can_transition_to` (package M1), green
//! right away. Two last ones are `advance`: Given `Draft`, When asked `Planned`,
//! Then transition is allowed and the task is listed in `Planned` by `list_by_status`;
//! Given `Done`, When asked `Running`, Then refusal `IllegalTransition` and status is unchanged.
//! Both fall: body still `unimplemented!()`.
//!
//! : would be compiled to the second. `#[path]`: the sandbox would be compiled.
//! Copy the module and left the export unverified (F-14).

use std::path::Path;

use stellwerk_core::contract::{DataClass, TaskLimits, TaskSpec, TaskStatus};
use stellwerk_store::{SqliteStore, TaskStore};
use stellwerk_task::lifecycle::{advance, apply_suspension, LifecycleError};
use stellwerk_task::runner::{suspension_status_from, CallVerdict};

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

/// `:memory:` The base lives for exactly as long as the test needs.
fn store() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).expect("store must open")
}

/// `TaskStore` Returns future, and tests are synchronous: `advance` It is called outside
/// Runtime — see its docs.
fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().expect("runtime must build")
}

/// `create` It puts `Draft`Then — a direct recording in the desired status.
async fn task_in(store: &SqliteStore, id: &str, status: TaskStatus) {
    store.create(spec(id)).await.expect("create must succeed");
    store
        .update_status(id, status)
        .await
        .expect("update must succeed");
}

#[test]
fn contract_allows_draft_to_planned() {
    assert!(TaskStatus::Draft.can_transition_to(TaskStatus::Planned));
}

#[test]
fn contract_forbids_draft_to_verified() {
    assert!(!TaskStatus::Draft.can_transition_to(TaskStatus::Verified));
}

#[test]
fn contract_allows_running_suspended_roundtrip() {
    assert!(TaskStatus::Running.can_transition_to(TaskStatus::Suspended));
    assert!(TaskStatus::Suspended.can_transition_to(TaskStatus::Running));
}

#[test]
fn contract_forbids_done_to_running() {
    assert!(!TaskStatus::Done.can_transition_to(TaskStatus::Running));
}

#[test]
fn contract_allows_verified_to_validated_but_not_back_to_running() {
    assert!(TaskStatus::Verified.can_transition_to(TaskStatus::Validated));
    assert!(!TaskStatus::Validated.can_transition_to(TaskStatus::Running));
}

#[test]
fn advance_writes_new_status_into_store() {
    let store = store();
    let rt = rt();
    rt.block_on(task_in(&store, "t-1", TaskStatus::Draft));

    let landed = advance(&store, "t-1", TaskStatus::Planned);

    assert_eq!(
        landed.expect("Permission granted contract transition."),
        TaskStatus::Planned
    );
    let planned = rt
        .block_on(store.list_by_status(TaskStatus::Planned))
        .expect("Selection must be readable.");
    assert!(
        planned.iter().any(|t| t.id == "t-1"),
        "Task must be listed in Planned, received. {planned:?}"
    );
}

#[test]
fn forbidden_advance_leaves_status_untouched() {
    let store = store();
    let rt = rt();
    rt.block_on(task_in(&store, "t-2", TaskStatus::Done));

    let refused = advance(&store, "t-2", TaskStatus::Running);

    assert!(
        matches!(refused, Err(LifecycleError::IllegalTransition { .. })),
        "Done -> Running must be IllegalTransition, received. {refused:?}"
    );
    let after = rt
        .block_on(store.status_of("t-2"))
        .expect("Reading must succeed.");
    assert_eq!(
        after,
        Some(TaskStatus::Done),
        "Forbidden transition must leave the status unchanged."
    );
}

#[test]
fn ask_from_running_reaches_awaiting_human_validation() {
    let store = store();
    let rt = rt();
    rt.block_on(task_in(&store, "t-3", TaskStatus::Running));

    // Given: a question from a person `Running` — direct transition through the contract is forbidden,
    // Therefore, the path must go through `Suspended`.
    assert_eq!(
        suspension_status_from(TaskStatus::Running, &CallVerdict::Ask),
        Some(TaskStatus::Suspended),
        "First step of the question in Running must be a pause."
    );
    assert_eq!(
        suspension_status_from(TaskStatus::Suspended, &CallVerdict::Ask),
        Some(TaskStatus::AwaitingHumanValidation),
        "Second step must be waiting for a human."
    );
    assert!(
        !TaskStatus::Running.can_transition_to(TaskStatus::AwaitingHumanValidation),
        "Running -> AwaitingHumanValidation must be denied."
    );

    // When: the pause is applied when the actual status of the task is stopped.
    let landed = apply_suspension(&store, "t-3", &CallVerdict::Ask).expect("Pause applies.");

    // Then: the last recorded status is waiting for a person.
    assert_eq!(landed, Some(TaskStatus::AwaitingHumanValidation));
    let after = rt
        .block_on(store.status_of("t-3"))
        .expect("Reading must succeed.");
    assert_eq!(after, Some(TaskStatus::AwaitingHumanValidation));
}

#[test]
fn suspended_from_running_stays_suspended() {
    let store = store();
    let rt = rt();
    rt.block_on(task_in(&store, "t-4", TaskStatus::Running));

    // Given: "ask someone" from `Running` One legal step, then a pause.
    // It doesn't continue itself.
    assert_eq!(
        suspension_status_from(TaskStatus::Running, &CallVerdict::Suspended),
        Some(TaskStatus::Suspended)
    );
    assert_eq!(
        suspension_status_from(TaskStatus::Suspended, &CallVerdict::Suspended),
        None,
        "Suspended does not pass through itself."
    );

    // When:
    let landed = apply_suspension(&store, "t-4", &CallVerdict::Suspended).expect("Pause applies.");

    // Then:
    assert_eq!(landed, Some(TaskStatus::Suspended));
    let after = rt
        .block_on(store.status_of("t-4"))
        .expect("Reading must succeed.");
    assert_eq!(after, Some(TaskStatus::Suspended));
}

#[test]
fn direct_running_to_awaiting_is_illegal() {
    let store = store();
    let rt = rt();
    rt.block_on(task_in(&store, "t-5", TaskStatus::Running));

    // When: direct transition to a person, bypassing a pause.
    let refused = advance(&store, "t-5", TaskStatus::AwaitingHumanValidation);

    // Then: the contract forbids — the seam must pass through. `Suspended`.
    assert!(
        matches!(refused, Err(LifecycleError::IllegalTransition { .. })),
        "Direct Running -> AwaitingHumanValidation must be IllegalTransition, received. {refused:?}"
    );
    let after = rt
        .block_on(store.status_of("t-5"))
        .expect("Reading must succeed.");
    assert_eq!(after, Some(TaskStatus::Running));
}
