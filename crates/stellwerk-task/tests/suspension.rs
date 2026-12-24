//! V1/s01: Auto suspend
//!
//! `Suspended -> AwaitingHumanValidation` Permission granted only when question is indeed assigned to a human
//! Human interaction-free run is not waiting for an answer
//! No one can give: he returns. `Suspended`, writes the reason and does not start the worker.
//! Silence does not become a resolution or an expectation of a solution (Law 6).

use std::cell::Cell;
use std::future::{ready, Future};
use std::path::Path;
use std::pin::Pin;

use stellwerk_core::contract::{
    DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass, TaskStatus,
};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::approval::{next_status, StatusEffect};
use stellwerk_task::runner::{
    run_once, suspension_status, Call, CallAttempt, CallVerdict, ExecOutcome, RiskRegistry, Worker,
    WorkerError,
};

const R3: ToolRisk = ToolRisk::Classified(RiskClass::R3);

struct FakeWorker {
    launches: Cell<usize>,
    registry: R3Registry,
}

impl FakeWorker {
    fn new() -> Self {
        Self {
            launches: Cell::new(0),
            registry: R3Registry,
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

/// In an interactive flow, `L5Owner` is asked for input. In a non-interactive run,
/// the gate must return `Suspended`, not `Allow`.
struct R3Registry;

impl RiskRegistry for R3Registry {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
        match (tool, module) {
            ("net", "http") => Ok(R3),
            _ => Err(PermissionError::TableIncomplete {
                risk: RiskClass::R0,
            }),
        }
    }
}

fn binding() -> ModelBinding {
    ModelBinding {
        id: "b-s01".into(),
        provider: "neuraldeep".into(),
        model_id: "m-s01".into(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 200_000,
        max_output: 8_000,
        budget_tokens_per_task: 43_000,
    }
}

fn attempt(task: &str, interactive: bool) -> CallAttempt {
    CallAttempt {
        task_id: task.into(),
        call: Call {
            tool: "net".into(),
            module: "http".into(),
            risk: R3,
            data: DataClass::Public,
            model: binding(),
            interactive,
        },
        caller: PolicyLevel::L5Owner,
        workspace_ref: "ws-s01".into(),
    }
}

/// Check for the run: the only place where the reason for the pause becomes observable.
/// Absence of a check — a failure, not a "reason was not found".
async fn receipt(store: &SqliteStore, task: &str) -> stellwerk_core::contract::Event {
    store
        .list_by_task(task)
        .await
        .expect("read receipts")
        .into_iter()
        .find(|event| event.event_type == "run.call")
        .unwrap_or_else(|| panic!("No receipt run.call for {task}"))
}

#[tokio::test]
async fn non_interactive_run_does_not_hang_and_does_not_allow() {
    // Given: an interactive call R3 from the owner — the gate wants to ask,
    // but there is no channel for the answer.
    let store = SqliteStore::open(Path::new(":memory:")).expect("store opens");
    let worker = FakeWorker::new();
    let task = "t-s01-no-question";

    // When: The run is expected to be direct, without timeout, converting silence into
    // acceptance. If the call had waited for an answer, the test would not have completed.
    let verdict = run_once(&attempt(task, false), &worker, &store)
        .await
        .expect("run returns");

    // Then: the pause is not a resolution or an inquiry addressed to a person.
    assert_eq!(verdict, CallVerdict::Suspended, "Someone can't answer");
    assert_ne!(
        verdict,
        CallVerdict::Allow,
        "Silence doesn't grant permission"
    );
    assert_ne!(verdict, CallVerdict::Ask, "A question hasn't been asked");
    assert_eq!(worker.spawned(), 0, "A pause doesn't start a worker");

    // Then: the absence of an inquiry is a separate state, not an expectation of a solution.
    assert_eq!(
        suspension_status(&verdict),
        Some(TaskStatus::Suspended),
        "A pause is retained as a pause"
    );
    assert_ne!(
        suspension_status(&verdict),
        Some(TaskStatus::AwaitingHumanValidation),
        "Silence doesn't reveal itself as waiting for a human"
    );
    assert_eq!(
        next_status(&verdict, R3),
        StatusEffect::Transition(TaskStatus::Suspended),
        "Production effect: pause, not AwaitingHumanValidation"
    );
    assert_ne!(
        next_status(&verdict, R3),
        StatusEffect::Transition(TaskStatus::AwaitingHumanValidation),
        "Transition to a human is triggered by lack of an answer"
    );

    // Then: the reason for the pause is recorded and named, not left empty.
    let paused = receipt(&store, task).await;
    assert_eq!(
        paused.payload.get("status").map(String::as_str),
        Some("Suspended"),
        "The check isn't recorded in its status"
    );
    let reason = paused.payload.get("reason").expect("Pause reason");
    assert!(
        !reason.trim().is_empty(),
        "The reason for the pause is empty"
    );

    // The same call, but interactive — a question exists only for a person.
    let asked_task = "t-s01-question";
    // When:
    let asked = run_once(&attempt(asked_task, true), &worker, &store)
        .await
        .expect("interactive run returns");

    // Then: a question is asked, and only the person can decide when to wait.
    assert_eq!(asked, CallVerdict::Ask);
    assert_eq!(worker.spawned(), 0, "Human doesn't start worker");
    assert_eq!(
        suspension_status(&asked),
        Some(TaskStatus::AwaitingHumanValidation),
        "Human validates AwaitingHumanValidation"
    );
    assert!(
        TaskStatus::Suspended.can_transition_to(TaskStatus::AwaitingHumanValidation),
        "Transition Suspended -> AwaitingHumanValidation should be achievable"
    );
    let asked_receipt = receipt(&store, asked_task).await;
    assert_eq!(
        asked_receipt.payload.get("status").map(String::as_str),
        Some("Asked"),
        "Question not in its current status"
    );
    assert!(
        !asked_receipt
            .payload
            .get("reason")
            .expect("Question reason")
            .trim()
            .is_empty(),
        "Question reason is empty"
    );
}

#[test]
fn suspension_status_distinguishes_question_from_silence() {
    // A question exists — waiting for a person is allowed.
    assert_eq!(
        suspension_status(&CallVerdict::Ask),
        Some(TaskStatus::AwaitingHumanValidation)
    );
    // A question does not exist — a separate pause, not a waiting for a solution.
    assert_eq!(
        suspension_status(&CallVerdict::Suspended),
        Some(TaskStatus::Suspended)
    );
    // Verdicts that do not stop the run do not turn into a pause.
    assert_eq!(suspension_status(&CallVerdict::Allow), None);
    assert_eq!(
        suspension_status(&CallVerdict::Deny {
            reason: "denied".into()
        }),
        None
    );
}
