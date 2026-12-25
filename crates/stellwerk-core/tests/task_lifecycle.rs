//! RED specification: a table of status transitions.
//!
//! The predicates `can_transition_to` / `is_terminal` are declared `todo!()` in the contract,
//! therefore the tests compile and fail. This is the instruction for the executor:
//! implement the transition table without changing the tests.

use stellwerk_core::contract::TaskStatus;

/// The full list of statuses: the test explicitly lists them to add a new status.
/// The terminal statuses are explicitly listed:
const ALL: [TaskStatus; 17] = [
    TaskStatus::Draft,
    TaskStatus::Planned,
    TaskStatus::Reviewed,
    TaskStatus::Delegated,
    TaskStatus::Running,
    TaskStatus::Suspended,
    TaskStatus::AwaitingHumanValidation,
    TaskStatus::EvidenceSubmitted,
    TaskStatus::Verified,
    TaskStatus::Validated,
    TaskStatus::HumanValidated,
    TaskStatus::Refuted,
    TaskStatus::Cancelled,
    TaskStatus::Rejected,
    TaskStatus::Done,
    TaskStatus::Failed,
    TaskStatus::Blocked,
];

/// The terminal statuses are explicitly listed: `is_terminal` The terminal statuses are explicitly listed:
/// The terminal statuses are explicitly listed:
const TERMINAL: [TaskStatus; 6] = [
    TaskStatus::Done,
    TaskStatus::Failed,
    TaskStatus::HumanValidated,
    TaskStatus::Refuted,
    TaskStatus::Cancelled,
    TaskStatus::Rejected,
];

#[test]
fn happy_path_chain_is_allowed() {
    // The terminal statuses are explicitly listed:
    let chain = [
        TaskStatus::Draft,
        TaskStatus::Planned,
        TaskStatus::Reviewed,
        TaskStatus::Delegated,
        TaskStatus::Running,
        TaskStatus::EvidenceSubmitted,
        TaskStatus::Verified,
        TaskStatus::Validated,
        TaskStatus::Done,
    ];
    for pair in chain.windows(2) {
        assert!(
            pair[0].can_transition_to(pair[1]),
            "{:?} → {:?} Must be permitted",
            pair[0],
            pair[1]
        );
    }
}

#[test]
fn suspend_and_resume_are_allowed() {
    assert!(TaskStatus::Running.can_transition_to(TaskStatus::Suspended));
    assert!(TaskStatus::Suspended.can_transition_to(TaskStatus::Running));
    // Pause is allowed until the run starts.
    assert!(TaskStatus::Delegated.can_transition_to(TaskStatus::Suspended));
}

#[test]
fn blocked_can_reopen_as_draft() {
    // Blocked is a request for a solution, not a dead end: it must be reopened.
    assert!(TaskStatus::Blocked.can_transition_to(TaskStatus::Draft));
    assert!(TaskStatus::Blocked.can_transition_to(TaskStatus::Planned));
}

#[test]
fn any_running_task_may_fail_or_block() {
    for from in [
        TaskStatus::Running,
        TaskStatus::Suspended,
        TaskStatus::Delegated,
    ] {
        assert!(
            from.can_transition_to(TaskStatus::Failed),
            "{from:?} → Failed"
        );
        assert!(
            from.can_transition_to(TaskStatus::Blocked),
            "{from:?} → Blocked"
        );
    }
}

#[test]
fn evidence_requires_a_run_first() {
    // EvidenceSubmitted can only be submitted during the run: without the run, there is nothing.
    // Present. This protects against "air evidence".
    assert!(!TaskStatus::Draft.can_transition_to(TaskStatus::EvidenceSubmitted));
    assert!(!TaskStatus::Planned.can_transition_to(TaskStatus::EvidenceSubmitted));
    assert!(!TaskStatus::Reviewed.can_transition_to(TaskStatus::EvidenceSubmitted));
    assert!(!TaskStatus::Delegated.can_transition_to(TaskStatus::EvidenceSubmitted));
}

#[test]
fn terminal_states_have_no_exits() {
    for terminal in TERMINAL {
        for target in ALL {
            assert!(
                !terminal.can_transition_to(target),
                "{terminal:?} → {target:?} Must be denied"
            );
        }
        assert!(
            terminal.is_terminal(),
            "{terminal:?} Terminal → Must be terminal"
        );
    }
}

#[test]
fn non_terminal_states_are_not_reported_terminal() {
    for status in ALL {
        if TERMINAL.contains(&status) {
            continue;
        }
        assert!(!status.is_terminal(), "{status:?} Must not be terminal");
    }
}

#[test]
fn self_transition_is_never_allowed() {
    for status in ALL {
        assert!(
            !status.can_transition_to(status),
            "{status:?} → Must be denied: run replaces human decision"
        );
    }
}

#[test]
fn cannot_skip_the_run_step() {
    // Delegated → Verified "skips" the run and the evidence check.
    assert!(!TaskStatus::Delegated.can_transition_to(TaskStatus::Verified));
    assert!(!TaskStatus::Planned.can_transition_to(TaskStatus::Validated));
    assert!(!TaskStatus::Draft.can_transition_to(TaskStatus::Done));
}

#[test]
fn validation_does_not_reopen_to_running() {
    // After the run is validated, the task should not simply return to work.
    assert!(!TaskStatus::Validated.can_transition_to(TaskStatus::Running));
    assert!(!TaskStatus::Verified.can_transition_to(TaskStatus::Running));
}

#[test]
fn status_serializes_in_pascal_case() {
    assert_eq!(
        serde_json::to_value(TaskStatus::EvidenceSubmitted).unwrap(),
        serde_json::json!("EvidenceSubmitted")
    );
    let restored: TaskStatus = serde_json::from_str("\"EvidenceSubmitted\"").expect("must parse");
    assert_eq!(restored, TaskStatus::EvidenceSubmitted);
}

#[test]
fn human_validation_and_refutation_are_explicit_states() {
    assert!(TaskStatus::Suspended.can_transition_to(TaskStatus::AwaitingHumanValidation));
    assert!(TaskStatus::AwaitingHumanValidation.can_transition_to(TaskStatus::HumanValidated));
    assert!(TaskStatus::EvidenceSubmitted.can_transition_to(TaskStatus::Refuted));

    // Cancel is a clear end of active states, not a silent disappearance.
    assert!(TaskStatus::Running.can_transition_to(TaskStatus::Cancelled));
    assert!(TaskStatus::Blocked.can_transition_to(TaskStatus::Cancelled));

    // The run is not a solution for a human: bypassing the waiting is not possible.
    assert!(
        !TaskStatus::Running.can_transition_to(TaskStatus::HumanValidated),
        "Running → HumanValidated must be denied: run does not replace human decision"
    );
    // Rebuttal is presented based on evidence, not on the ongoing run.
    assert!(
        !TaskStatus::Running.can_transition_to(TaskStatus::Refuted),
        "Running → Refuted must be denied: no evidence submitted"
    );
}

/// The rejection of a person is a failure of the task, not a cancellation. From
/// `AwaitingHumanValidation`, a person can explicitly accept (`HumanValidated`),
/// explicitly reject (`Failed`), or an operator can cancel (`Cancelled`). Rejection
/// is not routed through `Cancelled`: "a person denied" and "an operator cancelled" —
/// different solutions and must be distinguishable in the status.
#[test]
fn human_denial_fails_the_task_distinctly_from_cancellation() {
    assert!(
        TaskStatus::AwaitingHumanValidation.can_transition_to(TaskStatus::Failed),
        "AwaitingHumanValidation → Failed must be permitted: human refusal is a failure"
    );
    assert!(
        TaskStatus::AwaitingHumanValidation.can_transition_to(TaskStatus::HumanValidated),
        "AwaitingHumanValidation → HumanValidated must remain permitted"
    );
    assert!(
        TaskStatus::AwaitingHumanValidation.can_transition_to(TaskStatus::Cancelled),
        "AwaitingHumanValidation → Cancelled must remain permitted: operator cancellation"
    );

    // Refusal leads to the terminal. `Failed`There are no outgoing transitions for him.
    for target in ALL {
        assert!(
            !TaskStatus::Failed.can_transition_to(target),
            "Failed → {target:?} The path from scratch to closure is the only \"normal\" route."
        );
    }
    assert!(
        TaskStatus::Failed.is_terminal(),
        "The path from scratch to closure is the only \"normal\" route."
    );
}

#[test]
fn evidence_bindings_are_typed_and_absent_explicitly() {
    use stellwerk_core::contract::{
        CommitSha, EvidenceEntry, EvidenceKind, PolicyDigest, RecipeDigest,
    };

    let entry = EvidenceEntry {
        id: "e-1".to_owned(),
        task_id: "t-1".to_owned(),
        kind: EvidenceKind::ModelClaim,
        command: String::new(),
        result_hash: "h".to_owned(),
        ts: "2026-01-01T00:00:00Z".to_owned(),
        recipe_digest: Some(RecipeDigest("r".to_owned())),
        policy_digest: Some(PolicyDigest("p".to_owned())),
        model_fingerprint: None,
        commit_sha: Some(CommitSha("c".to_owned())),
    };

    let json = serde_json::to_value(&entry).expect("serialize");
    assert_eq!(json["recipe_digest"], serde_json::json!("r"));
    assert_eq!(json["policy_digest"], serde_json::json!("p"));
    assert_eq!(
        json["model_fingerprint"],
        serde_json::Value::Null,
        "An invalid binding is an explicit null, not an empty string."
    );
    let restored: EvidenceEntry = serde_json::from_value(json).expect("parse");
    assert_eq!(restored, entry);
}
