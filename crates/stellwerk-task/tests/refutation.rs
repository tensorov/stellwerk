//! V1/o04: `Refuted` It is accepted only with the named reason and link to.
//! The contradicting data.
//!
//! Refutation without a reason is indistinguishable from denial without a reason: an empty line.
//! Whitespace is absence, not basis (Article 6). Reference to
//! Contradictory data is not lost: without it, there is nowhere to compare with
//! data. `Refuted` — human decision on presented evidence, not verdict on run's failure, so it
//! does not become `Failed`.

use std::cell::Cell;
use std::future::{ready, Future};
use std::path::Path;
use std::pin::Pin;

use stellwerk_core::contract::{
    DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass, TaskStatus,
};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::SqliteStore;
use stellwerk_task::evidence::{
    evaluate, evidence_status, model_claim, refutation, refutation_entry, tool_attestation,
    validation, EvidenceEntry, EvidenceLedger, EvidenceStatus, LedgerError, RefutationError,
    FIXTURE_VALIDATION_LABEL,
};
use stellwerk_task::runner::{
    resume_after_human_validation, run_once_resuming, Call, CallAttempt, ExecOutcome,
    ResumeOutcome, RiskRegistry, RunOutcome, StopReason, Verdict, Worker, WorkerError,
};

const TASK: &str = "t-refutation";
/// Denial time is fixed: check the basis of the denial, not the time of recording.
const TS: &str = "2026-11-02T00:00:00Z";
const TEST_CMD: &str = "cargo test -p stellwerk-task --test refutation";
const BASIS: &str = "the attestation hash does not match the recorded artifact";
const REFUTING_DATA: &str =
    "sha256:0000000000000000000000000000000000000000000000000000000000000000";

/// Verified chain: presenting is what there is, no decision yet from a human.
fn attested() -> Vec<EvidenceEntry> {
    vec![
        model_claim(TASK, "e-claim", "h-claim", TS),
        tool_attestation(TASK, "e-tool", TEST_CMD, "h-tool", TS),
    ]
}

#[test]
fn refuted_requires_stated_basis() {
    // Given/When: basis is empty. Then: denial is rejected, not accepted — and
    // otherwise it would be indistinguishable from a refusal without reason.
    assert_eq!(
        refutation("", REFUTING_DATA),
        Err(RefutationError::MissingBasis),
        "The base is empty — it is the absence of a reason, not a reason."
    );

    // When: basis consists only of whitespace. Then: this too is absence.
    assert_eq!(
        refutation("   ", REFUTING_DATA),
        Err(RefutationError::MissingBasis),
        "A blank base is not named."
    );

    // When: The rejection evidence link is empty or blank.
    // Then: Check for rejection.
    assert_eq!(
        refutation(BASIS, ""),
        Err(RefutationError::MissingRefutingData),
        "A link to contradicting data is mandatory."
    );
    assert_eq!(
        refutation(BASIS, "  "),
        Err(RefutationError::MissingRefutingData),
        "A blank link is the absence of a link."
    );

    // Given/When: named and foundation, and link. Then: denial is accepted.
    let accepted = refutation(BASIS, REFUTING_DATA).expect("A reason and a link are named.");

    // Then: denial — `Refuted`, but not `Failed`: run failure and
    // human denial of evidence — different facts.
    assert_eq!(
        accepted.status(),
        TaskStatus::Refuted,
        "The accepted rebuttal converts the task to Refuted."
    );
    assert_ne!(
        accepted.status(),
        TaskStatus::Failed,
        "Validation is not turned into Failed."
    );
    assert_eq!(
        accepted.basis(),
        BASIS,
        "The basis remains, not thrown away after checking."
    );
    assert_eq!(
        accepted.refuting_data(),
        REFUTING_DATA,
        "The link to the contradicting data is not lost."
    );

    // Given: the same chain plus typical human Validation.
    let mut validated = attested();
    validated.push(validation(
        TASK,
        "e-human",
        "owner reviewed the diff and accepted",
        "h-tool",
        TS,
    ));
    // Then: typical Validation — it is acceptance, not denial.
    assert_eq!(
        evidence_status(&validated),
        EvidenceStatus::HumanValidated,
        "Human Validation remains as Acceptance."
    );
    assert_ne!(
        TaskStatus::HumanValidated,
        accepted.status(),
        "Acceptance and Rejection are different solutions."
    );
}

/// V1/s03: "denied, but completed" is impossible. After `Refuted` No
/// outgoing transitions, the named foundation remains after denial, not
/// lost when the chain stops.
#[test]
fn done_after_refuted_is_rejected() {
    // Given: accepted denial with named foundation and link to data.
    let accepted = refutation(BASIS, REFUTING_DATA).expect("A reason and a link are named.");

    // Then: the task is reversed into `Refuted`.
    assert_eq!(
        accepted.status(),
        TaskStatus::Refuted,
        "The accepted rebuttal converts the task to Refuted."
    );

    // (b) Then: there is no transition from `Refuted` to any completion, validation, or itself.
    // The checks are on precise goals, not just "Not Done".
    assert!(
        !TaskStatus::Refuted.can_transition_to(TaskStatus::Done),
        "Rejected but completed — Forbidden."
    );
    assert!(
        !TaskStatus::Refuted.can_transition_to(TaskStatus::Validated),
        "Rejected evidence cannot be validated."
    );
    assert!(
        !TaskStatus::Refuted.can_transition_to(TaskStatus::Refuted),
        "Transition to itself is forbidden and for Refuted."
    );

    // (e) Then: `Refuted` — the end of the life cycle.
    assert!(
        TaskStatus::Refuted.is_terminal(),
        "Refuted is Terminated: the chain does not continue after Rejection."
    );

    // (f) Then: the foundation and link to the contradicting data are not lost during
    // stop — the denial remains verifiable, not decorative.
    assert_eq!(
        accepted.basis(),
        BASIS,
        "The basis remains after the chain stops."
    );
    assert_eq!(
        accepted.refuting_data(),
        REFUTING_DATA,
        "The link to the contradicting data is retained after the chain stops."
    );
}

// --- V2-07c: rejection as a link in the chain (not absence and not "waiting for a person") ---

/// Rejection record: the constructor, not the literal `EvidenceEntry`.
fn refuted_entry(id: &str) -> EvidenceEntry {
    refutation_entry(TASK, id, BASIS, REFUTING_DATA, TS).expect("A reason and a link are named.")
}

/// Good verdict for the run: the rejection is checked, not the run's quality.
fn valid_outcome() -> RunOutcome {
    RunOutcome {
        stop_reason: StopReason::Stop,
        tool_steps: 2,
        turns: 3,
        total_input_tokens: 1_000,
        verdict: Verdict::Valid,
    }
}

#[test]
fn refuted_chain_is_refuted_not_unattested() {
    // Given: a chain of only rejection — there are no verifications at all.
    let refuted = evidence_status(&[refuted_entry("e-refuted")]);
    // Then: "a person rejected" differs from "no one verified" (law 6).
    assert_eq!(refuted, EvidenceStatus::Refuted);
    assert_ne!(refuted, EvidenceStatus::Unattested);
    let label = EvidenceStatus::Refuted.label();
    for other in [
        EvidenceStatus::Unattested,
        EvidenceStatus::AwaitingHumanValidation,
        EvidenceStatus::HumanValidated,
    ] {
        assert_ne!(label, other.label(), "The Refuted has its own mark.");
    }

    // Given: rejection on top of verification and human Validation.
    let mut mixed = attested();
    mixed.push(validation(
        TASK,
        "e-human",
        "owner reviewed the diff",
        "h-tool",
        TS,
    ));
    mixed.push(refuted_entry("e-refuted"));
    // Then: the rejected chain is not "accepted by a person".
    assert_eq!(evidence_status(&mixed), EvidenceStatus::Refuted);
}

#[test]
fn evaluate_reports_a_refutation_and_does_not_pass() {
    let gate = evaluate(&valid_outcome(), &[refuted_entry("e-refuted")]);
    assert!(!gate.passed);
    assert_eq!(gate.missing, vec![format!("refuted: {BASIS}")]);
    assert!(
        !gate
            .missing
            .iter()
            .any(|reason| reason.contains("There is no ToolAttestation.")),
        "Refutation is a reason, not the absence of attestation (Article 6)."
    );
    assert!(
        !gate.chain_tail_hash.is_empty(),
        "The tail of the chain is calculated."
    );
}

/// Replacer with given records: the filter for the task does the runner.
struct FixedLedger {
    entries: Vec<EvidenceEntry>,
}

impl EvidenceLedger for FixedLedger {
    fn append(&mut self, _entry: &EvidenceEntry) -> Result<(), LedgerError> {
        Ok(())
    }

    fn entries(&self, _task_id: &str) -> Vec<EvidenceEntry> {
        self.entries.clone()
    }
}

#[derive(Default)]
struct AllowRegistry;

impl RiskRegistry for AllowRegistry {
    fn risk_of(&self, _tool: &str, _module: &str) -> Result<ToolRisk, PermissionError> {
        Ok(ToolRisk::Classified(RiskClass::R0))
    }
}

/// End-to-end acceptance is proven by the meter, not by the absence of a receipt.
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
async fn run_once_resuming_on_a_refuted_ledger_never_calls_the_worker() {
    // Given: TASK contains a denial.
    let ledger = FixedLedger {
        entries: vec![refuted_entry("e-refuted")],
    };
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = CountingWorker::default();
    assert_eq!(
        resume_after_human_validation(&ledger, TASK),
        EvidenceStatus::Refuted,
        "This task's refutation is visible in the resumption."
    );

    // When: The denied run is resumed.
    let outcome = run_once_resuming(&allow_attempt(TASK), &worker, &store, &ledger)
        .await
        .expect("Restart.");

    // Then: It is Refuted, not "waiting for a person," and the worker does not start.
    assert_eq!(outcome, ResumeOutcome::Refuted);
    assert_eq!(worker.spawned(), 0, "The refuted run is not restarted.");
}

#[test]
fn fixture_validation_is_not_a_human_decision() {
    let mut chain = attested();
    chain.push(validation(
        TASK,
        "e-fixture",
        FIXTURE_VALIDATION_LABEL,
        "h-tool",
        TS,
    ));
    assert_eq!(
        evidence_status(&chain),
        EvidenceStatus::AwaitingHumanValidation
    );
}

#[test]
fn validation_without_a_refutation_is_still_human_validated() {
    let mut chain = attested();
    chain.push(validation(
        TASK,
        "e-human",
        "owner reviewed the diff",
        "h-tool",
        TS,
    ));
    assert_eq!(evidence_status(&chain), EvidenceStatus::HumanValidated);
}
