//! V1/o03: transition `AwaitingHumanValidation → HumanValidated` Explicitly required.
//! Human-written.
//!
//! Silence, empty `task_id`, empty or blank `subject` — this is a lack of
//! solution, not a solution. To merge them with human consent would mean
//! to give a non-distinguishable defect for acceptance (Article 6). The fixture
//! marked `FIXTURE_VALIDATION_LABEL` is still not a solution.

use std::cell::Cell;
use std::future::{ready, Future};
use std::path::Path;
use std::pin::Pin;

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::SqliteStore;
use stellwerk_task::evidence::{
    evidence_status, model_claim, tool_attestation, validation, EvidenceEntry, EvidenceLedger,
    EvidenceStatus, LedgerError, FIXTURE_VALIDATION_LABEL,
};
use stellwerk_task::runner::{
    resume_after_human_validation, run_once_resuming, Call, CallAttempt, ExecOutcome,
    ResumeOutcome, RiskRegistry, Worker, WorkerError,
};

const TASK: &str = "t-human-validation";
/// Another task: its validation is not a solution for `TASK`.
const OTHER: &str = "t-other-task";
/// Fixed time: the solution is checked, not the time of its recording.
const TS: &str = "2026-11-02T00:00:00Z";
const TEST_CMD: &str = "cargo test -p stellwerk-task --test human_validation";
/// The subject of human decision: who and what decided. It goes into the `command` field of the `Validation` entry.
/// There is no separate field for "who checked" in the `EvidenceEntry`.
const HUMAN_SUBJECT: &str = "owner reviewed the diff and accepted";

/// Verified chain without human `Validation`: present something,
/// but the solution is still not there.
fn attested() -> Vec<EvidenceEntry> {
    vec![
        model_claim(TASK, "e-claim", "h-claim", TS),
        tool_attestation(TASK, "e-tool", TEST_CMD, "h-tool", TS),
    ]
}

/// The leader who deliberately does not filter by task: `entries` Returns all records
/// Any `task_id`This test shows that the custom filter, not the
/// discipline, does not allow validation from outside.
struct LeakyLedger {
    entries: Vec<EvidenceEntry>,
}

impl EvidenceLedger for LeakyLedger {
    fn append(&mut self, _entry: &EvidenceEntry) -> Result<(), LedgerError> {
        Ok(())
    }

    fn entries(&self, _task_id: &str) -> Vec<EvidenceEntry> {
        self.entries.clone()
    }
}

#[test]
fn resume_only_on_own_task_validation() {
    // Given: a validated run of TASK and a human Validation of a different task.
    let mut foreign = attested();
    foreign.push(validation(OTHER, "e-foreign", HUMAN_SUBJECT, "h-tool", TS));
    let foreign_ledger = LeakyLedger { entries: foreign };
    assert_eq!(
        foreign_ledger.entries("unrelated").len(),
        3,
        "Validation of another task restarts the run."
    );

    // When/Then (a): the validation of the different task does not restart the run of TASK.
    assert_eq!(
        resume_after_human_validation(&foreign_ledger, TASK),
        EvidenceStatus::AwaitingHumanValidation,
        "The validation of the main task restarts the run without validation."
    );

    // When (b): the Validation of the same TASK is added to the same session.
    let mut own = attested();
    own.push(validation(OTHER, "e-foreign", HUMAN_SUBJECT, "h-tool", TS));
    own.push(validation(TASK, "e-own", HUMAN_SUBJECT, "h-tool", TS));
    let own_ledger = LeakyLedger { entries: own };
    // Then: the custom validation of the same TASK restarts the run.
    assert_eq!(
        resume_after_human_validation(&own_ledger, TASK),
        EvidenceStatus::HumanValidated,
        "The run without validation waits for a human."
    );

    // When (c): there is no human Validation at all.
    let none_ledger = LeakyLedger {
        entries: attested(),
    };
    // Then: the run waits for a human, not restarts.
    assert_eq!(
        resume_after_human_validation(&none_ledger, TASK),
        EvidenceStatus::AwaitingHumanValidation,
        "The run with validation waits for a human."
    );

    // When (d): Validation without task_id.
    let mut no_task = attested();
    no_task.push(validation("", "e-no-task", HUMAN_SUBJECT, "h-tool", TS));
    let no_task_ledger = LeakyLedger { entries: no_task };
    // Then: record does not identify task — no resumption.
    assert_eq!(
        resume_after_human_validation(&no_task_ledger, TASK),
        EvidenceStatus::AwaitingHumanValidation,
        "Validation without task_id does not restart the run."
    );
}

#[test]
fn transition_requires_explicit_record() {
    // Given: chain with permission and without human Validation.
    let chain = attested();
    assert_eq!(
        chain.len(),
        2,
        "Fixture consists of assertion and evidence: {chain:?}"
    );
    // When/Then: without human validation, no one accepts — result waits for human.
    assert_eq!(
        evidence_status(&chain),
        EvidenceStatus::AwaitingHumanValidation,
        "Evidence without human decision does not advance status."
    );

    // When: human Validation with non-empty task_id and subject.
    let mut validated = chain.clone();
    validated.push(validation(TASK, "e-human", HUMAN_SUBJECT, "h-tool", TS));
    // Then: only explicit record allows transition.
    assert_eq!(
        evidence_status(&validated),
        EvidenceStatus::HumanValidated,
        "Human Validation with task_id and subject is a clear decision."
    );

    // When: same Validation, but without task_id.
    let mut no_task = chain.clone();
    no_task.push(validation("", "e-no-task", HUMAN_SUBJECT, "h-tool", TS));
    // Then: without task does not identify solution — transition is denied.
    assert_eq!(
        evidence_status(&no_task),
        EvidenceStatus::AwaitingHumanValidation,
        "Validation without task_id is not a human decision."
    );

    // When: subject is empty.
    let mut empty_subject = chain.clone();
    empty_subject.push(validation(TASK, "e-empty", "", "h-tool", TS));
    // Then: solution is not named — it's not a record, but its absence.
    assert_eq!(
        evidence_status(&empty_subject),
        EvidenceStatus::AwaitingHumanValidation,
        "Validation with an empty subject does not solve anything."
    );

    // When: The subject consists only of spaces.
    let mut whitespace_subject = chain.clone();
    whitespace_subject.push(validation(TASK, "e-space", "   ", "h-tool", TS));
    // Then: Spaces are not a solution.
    assert_eq!(
        evidence_status(&whitespace_subject),
        EvidenceStatus::AwaitingHumanValidation,
        "Validation with a blank subject does not solve anything."
    );

    // When: The only Validation is explicitly marked fixture.
    let mut fixture = chain;
    fixture.push(validation(
        TASK,
        "e-fixture",
        FIXTURE_VALIDATION_LABEL,
        "h-tool",
        TS,
    ));
    // Then: The fixture remains non-resolution, even with task_id.
    assert_eq!(
        evidence_status(&fixture),
        EvidenceStatus::AwaitingHumanValidation,
        "The fixture tag does not validate the run for acceptance."
    );
}

// --- V2-03: Resumption is resolved by the evidence status before the worker starts ---

/// Repository, allowing R0: needed to ensure that an untested path reached the REAL
/// call to the worker, and the start counter was showing something.
#[derive(Default)]
struct AllowRegistry;

impl RiskRegistry for AllowRegistry {
    fn risk_of(&self, _tool: &str, _module: &str) -> Result<ToolRisk, PermissionError> {
        Ok(ToolRisk::Classified(RiskClass::R0))
    }
}

/// Counting worker: The number of runs is separated from the fact of event recording, so
/// "Worker not called" cannot be removed from the absence of a receipt.
#[derive(Default)]
struct CountingWorker {
    launches: Cell<usize>,
    registry: AllowRegistry,
}

type Exec<'a> = Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + 'a>>;

impl Worker for CountingWorker {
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

fn public_binding() -> ModelBinding {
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

fn allow_attempt(task: &str) -> CallAttempt {
    CallAttempt {
        task_id: task.into(),
        call: Call {
            tool: "r0".into(),
            module: "fs".into(),
            risk: ToolRisk::Classified(RiskClass::R0),
            data: DataClass::Public,
            model: public_binding(),
            interactive: false,
        },
        caller: PolicyLevel::L2Contributor,
        workspace_ref: "ws-stellwerk".into(),
    }
}

#[tokio::test]
async fn resume_outcome_reports_own_validation_without_running_worker() {
    // Given: The human Validation of the TASK itself.
    let mut own = attested();
    own.push(validation(OTHER, "e-foreign", HUMAN_SUBJECT, "h-tool", TS));
    own.push(validation(TASK, "e-own", HUMAN_SUBJECT, "h-tool", TS));
    let ledger = LeakyLedger { entries: own };
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = CountingWorker::default();

    // When: Resumption of a previously accepted run.
    let outcome = run_once_resuming(&allow_attempt(TASK), &worker, &store, &ledger)
        .await
        .expect("Restart.");

    // Then: The run has already been accepted by a person, the worker does not start.
    assert_eq!(outcome, ResumeOutcome::AlreadyHumanValidated);
    assert_eq!(worker.spawned(), 0, "Accepted run does not restart.");
}

#[tokio::test]
async fn resume_outcome_foreign_validation_is_not_already_validated() {
    // Given: evidence TASK, but Validation belongs to another task.
    let mut foreign = attested();
    foreign.push(validation(OTHER, "e-foreign", HUMAN_SUBJECT, "h-tool", TS));
    let ledger = LeakyLedger { entries: foreign };
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = CountingWorker::default();

    // When: resuming TASK.
    let outcome = run_once_resuming(&allow_attempt(TASK), &worker, &store, &ledger)
        .await
        .expect("Restart.");

    // Then: the validation from another task does not resume the run — the result waits for a human.
    assert_eq!(outcome, ResumeOutcome::AwaitingHumanValidation);
    assert_ne!(outcome, ResumeOutcome::AlreadyHumanValidated);
    assert_eq!(
        worker.spawned(),
        0,
        "The validation is not running the worker."
    );
}
