//! `Rejected` is an explicit user cancellation, distinct from operator
//! cancellation (`Cancelled`), human evidence refutation (`Refuted`), and
//! failed execution (`Failed`).

use stellwerk_core::contract::TaskStatus;

#[test]
fn rejected_is_a_distinct_terminal_user_cancellation() {
    assert!(TaskStatus::Rejected.is_terminal());
    assert_ne!(TaskStatus::Rejected, TaskStatus::Cancelled);
    assert_ne!(TaskStatus::Rejected, TaskStatus::Refuted);
    assert_ne!(TaskStatus::Rejected, TaskStatus::Failed);

    for target in [TaskStatus::Done, TaskStatus::Failed, TaskStatus::Cancelled] {
        assert!(
            !TaskStatus::Rejected.can_transition_to(target),
            "Rejected must not transition to {target:?}"
        );
    }

    for source in [
        TaskStatus::Draft,
        TaskStatus::Planned,
        TaskStatus::Reviewed,
        TaskStatus::Delegated,
        TaskStatus::Running,
        TaskStatus::Suspended,
        TaskStatus::AwaitingHumanValidation,
        TaskStatus::Blocked,
    ] {
        assert!(
            source.can_transition_to(TaskStatus::Rejected),
            "{source:?} must be cancellable by the user"
        );
    }

    assert!(
        !TaskStatus::EvidenceSubmitted.can_transition_to(TaskStatus::Rejected),
        "submitted evidence is closed by verification/refutation, not user cancellation"
    );
}

#[test]
fn rejected_serializes_as_a_unique_pascal_case_state() {
    let json = serde_json::to_value(TaskStatus::Rejected).expect("serialize Rejected");
    assert_eq!(json, serde_json::json!("Rejected"));
    let restored: TaskStatus = serde_json::from_value(json).expect("deserialize Rejected");
    assert_eq!(restored, TaskStatus::Rejected);
}
