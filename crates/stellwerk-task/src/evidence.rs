//! # Chain of evidence and staged gate
//!
//! `GateResult.passed` decides whether a packet is considered completed — that is, this
//! chain is precisely why tests are written. Therefore, it is declared earlier
//! implementation: failing test, referencing a non-existent module, not
//! is compiled, and the compilation error says nothing about the gate.
//!
//! Types `EvidenceKind`/`EvidenceEntry`/`GateResult` declared in
//! `stellwerk_core::contract` and here ONLY are re-exported: the second declaration
//! would cause two definitions of one concept, and they would silently diverge, and
//! the divergence would be detected in foreign code.
//!
//! GREEN M2/packet-12c: gate counts three conditions in a chain, tail - SHA-256 without
//! time and randomness.

use crate::runner::{RunOutcome, Verdict};
use sha2::{Digest, Sha256};
use stellwerk_core::contract::TaskStatus;
use thiserror::Error;

pub use stellwerk_core::contract::{EvidenceEntry, EvidenceKind, GateResult};

/// Tail hash: without it, genesis would match with "a chain of one arbitrary"
/// record", and the tail, which can be issued as genesis, does not protect anything.
const CHAIN_TAIL_SEED: &str = "stellwerk-evidence-chain-v1";

/// Tail placeholder for RED (M2/packet-12b). `evaluate` it does not return: it
/// remains the benchmark against which the current tail is compared, otherwise there would be nothing to compare it to
/// Named constant, not an empty string — an empty string would mean
/// «not counted», but such a state does not exist for a hash.
pub const CHAIN_TAIL_PENDING: &str = "unimplemented-sha2-m2-packet-12c";

/// Refusal to write to the chain. A separate type, not `()`Failed delivery and accepted
/// record — different observations, and their merging would result in a refusal for success (Law 6).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum LedgerError {
    /// The chain is unavailable: the network or storage did not respond. The reason is saved
    /// Literally, otherwise the failure investigation gets a fabricated response.
    #[error("evidence ledger unavailable: {reason}")]
    Unavailable { reason: String },
    /// The storage mutex is poisoned: the flow dropped, holding the lock. Separate
    /// variant, not `Unavailable`: storage poisoning and storage failure investigation -
    /// different actions, and merging would erase the difference (Law 6).
    #[error("evidence ledger mutex poisoned")]
    Poisoned,
}

/// Chain of evidence as a boundary for writing. The network will appear in a later packet,
/// but for now, the trait does not allow inventing a second place where records live.
///
/// `ModelClaim` The model writes, and the command is empty. The prohibition of the command exists in
/// the constructor `model_claim`, where `command` — is not a parameter, but a constant: parameter
/// By the side of the construction, a certificate that no one has ever produced would be made.
pub trait EvidenceLedger {
    /// Accept the record. Refusal returns, not loses: the record, about which
    /// no one knows, and the record that was rejected, look the same.
    fn append(&mut self, entry: &EvidenceEntry) -> Result<(), LedgerError>;

    /// Records of the task in the order of recording: the tail, which does not depend on the order, does
    /// not protect against the rearrangement of evidence.
    fn entries(&self, task_id: &str) -> Vec<EvidenceEntry>;
}

/// Record `ModelClaim` — the only way to collect it. The command is not ACCEPTED:
/// empty line here — fact ("tool was not run"), but the parameter would make it
/// its plausibility as a one-line forgery (law 1).
pub fn model_claim(task_id: &str, id: &str, result_hash: &str, ts: &str) -> EvidenceEntry {
    EvidenceEntry {
        id: id.to_owned(),
        task_id: task_id.to_owned(),
        kind: EvidenceKind::ModelClaim,
        command: String::new(),
        result_hash: result_hash.to_owned(),
        ts: ts.to_owned(),
        recipe_digest: None,
        policy_digest: None,
        model_fingerprint: None,
        commit_sha: None,
    }
}

/// Record `ToolAttestation` — proof that the tool ACTUALLY
/// was run and its result is fixed. Unlike `model_claim`, command
/// here IS ACCEPTED: the recorded run and is proof, and without it
/// certifications are absent — an empty command would mean 'the tool was not run',
/// that is, a claim of the model, not a check (law 1).
///
/// The constructor authority is NOT (decision 5): it does not decide whether the check
/// was relevant — this is done by the`orchestrator::execute`caller, and it is responsible for
/// this is the same person. Here, the form of the fact is recorded, not the right to declare the result acceptable.
pub fn tool_attestation(
    task_id: &str,
    id: &str,
    command: &str,
    result_hash: &str,
    ts: &str,
) -> EvidenceEntry {
    EvidenceEntry {
        id: id.to_owned(),
        task_id: task_id.to_owned(),
        kind: EvidenceKind::ToolAttestation,
        command: command.to_owned(),
        result_hash: result_hash.to_owned(),
        ts: ts.to_owned(),
        recipe_digest: None,
        policy_digest: None,
        model_fingerprint: None,
        commit_sha: None,
    }
}

/// Test marker `Validation`. Named constant, not an empty string:
/// Fixture indistinguishable from human solution would pass test as acceptance
/// (Solution 5). `evidence_status` This marker distinguishes fixture from human solution
/// solution, therefore testable `Validation` acceptable only with it `subject`.
pub const FIXTURE_VALIDATION_LABEL: &str = "fixture: not a human decision";

/// Record `Validation` — SEPARATE, CLEAR solution of a person. `subject` — who and how
/// solved; he lies in `command`, because the fields «who checked» are `EvidenceEntry`
/// still not: P03 added bindings, but not the author of the solution.
///
/// Testable `Validation` allowed only as explicitly marked fixture — with
/// `FIXTURE_VALIDATION_LABEL` in `subject`; `evidence_status` such record decision
/// a person does not count.
pub fn validation(
    task_id: &str,
    id: &str,
    subject: &str,
    result_hash: &str,
    ts: &str,
) -> EvidenceEntry {
    EvidenceEntry {
        id: id.to_owned(),
        task_id: task_id.to_owned(),
        kind: EvidenceKind::Validation,
        command: subject.to_owned(),
        result_hash: result_hash.to_owned(),
        ts: ts.to_owned(),
        recipe_digest: None,
        policy_digest: None,
        model_fingerprint: None,
        commit_sha: None,
    }
}

/// Why denial is rejected. Separate type, not `()`: denial without
/// bases and refutation without reference to data are different reasons, and merged
/// the reason is indistinguishable from the unexamined (law 6).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RefutationError {
    /// The basis is not named. Refutation without a basis is indistinguishable from a refusal without
    /// reasons, therefore it is a refusal, not a silent default.
    #[error(
        "refutation without a stated basis: a refutation must name why the evidence is refuted"
    )]
    MissingBasis,
    /// Reference to refuting data is not named. Checking refutation is not
    /// by what, therefore the record is not accepted.
    #[error("refutation without a reference to refuting data: the refutation must point at the data that refute the claim")]
    MissingRefutingData,
}

/// Accepted rejection: named basis PLUSS reference to refuting data.
/// Both fields are preserved: discarded reference would leave rejection, which
/// cannot be verified with data, and it would again become indistinguishable from denial.
///
/// This `TaskStatus`-level: `status()` returns exactly `Refuted`, not
/// `Failed` — run failure and human denial of different facts. Record type
/// `EvidenceKind::Refuted` (ADR-0024) — another layer: refutation as a link
/// chains, not as a task status; name coincidence is intentional.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refutation {
    basis: String,
    refuting_data: String,
}

/// Collect refutation. The basis and reference to refuting data must be
/// non-empty after `trim`: empty line and spaces — this is absence of value, and
/// not the basis (Law 6).
pub fn refutation(basis: &str, refuting_data: &str) -> Result<Refutation, RefutationError> {
    let basis = basis.trim();
    if basis.is_empty() {
        return Err(RefutationError::MissingBasis);
    }
    let refuting_data = refuting_data.trim();
    if refuting_data.is_empty() {
        return Err(RefutationError::MissingRefutingData);
    }
    Ok(Refutation {
        basis: basis.to_owned(),
        refuting_data: refuting_data.to_owned(),
    })
}

impl Refutation {
    /// The status to which the accepted refutation is converted. `Refuted` terminable and
    /// distinct from `Failed`: the presented evidence is refuted, not
    /// progon.
    pub fn status(&self) -> TaskStatus {
        TaskStatus::Refuted
    }

    /// Named basis. Preserved in its entirety: the basis is that by which
    /// Refutation can be verified, not a mark «refuted».
    pub fn basis(&self) -> &str {
        &self.basis
    }

    /// Link to refuting data. It is not lost: without it, refutation has nothing
    /// Compare with data.
    pub fn refuting_data(&self) -> &str {
        &self.refuting_data
    }
}

/// Record `Refuted` — Refutation as a link in the chain (ADR-0024). Basis
/// placed in `command`: separate field «why» `EvidenceEntry` no, and
/// The basis is what the refutation can be checked against. `result_hash` —
/// SHA-256 Links to refuting data, not the text of the basis: they verify the data,
/// while the basis only names the reason.
///
/// Four binding fields remain `None`: human refutation is not
/// an attestation of launch, so it has no recipe, no policy, no imprint
/// models, no commit. `None` here - explicit 'inapplicable', not a skip (law 6).
///
/// Constructor authority is not (decision 5): it does not decide whether
/// refutation is justified - this is done by a person, and he is responsible for it.
/// Here the form of the fact is recorded, not the right to declare the result refuted.
pub fn refutation_entry(
    task_id: &str,
    id: &str,
    basis: &str,
    refuting_data: &str,
    ts: &str,
) -> Result<EvidenceEntry, RefutationError> {
    let refutation = refutation(basis, refuting_data)?;
    Ok(EvidenceEntry {
        id: id.to_owned(),
        task_id: task_id.to_owned(),
        kind: EvidenceKind::Refuted,
        command: refutation.basis().to_owned(),
        result_hash: sha256_hex(refutation.refuting_data().as_bytes()),
        ts: ts.to_owned(),
        recipe_digest: None,
        policy_digest: None,
        model_fingerprint: None,
        commit_sha: None,
    })
}

/// The state of the result relative to the person's decision (decision 5).
///
/// Separate type, not `bool` and not an empty string: absence of solution and conscious
/// human response is indistinguishable, if reduced to a flag (Law 6). `Done` here is not
/// declared: while human `Validation` no, the result WAITS for a human, and none
/// `Done`, no `gate PASS` does not appear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceStatus {
    /// `ToolAttestation` in the chain: nothing to present - text of the model
    /// is not a proof (Law 1). This is NOT 'waiting for a person': there is nothing to wait for.
    Unattested,
    /// The attestation of the actual check is present, but there is no person's decision. Result
    /// waiting for a person; `Done` is not announced.
    AwaitingHumanValidation,
    /// The person clearly rejected the result (human `Validation`, not a fixture).
    HumanValidated,
    /// The person refuted the evidence: this is a decision on the presented, not
    /// absence of certification and not the expectation of a decision. Merge `Refuted` with
    /// `Unattested` or `AwaitingHumanValidation` would make 'no one',
    /// certified' indistinguishable from 'someone refuted' (Law 6).
    Refuted,
}

impl EvidenceStatus {
    /// State marker for output. Own line for each: fused "not ready"
    /// indistinguishable from unprocessed, a `gate=waits for a person` relies on output N1
    /// exactly on it.
    pub fn label(self) -> &'static str {
        match self {
            EvidenceStatus::Unattested => "unattested",
            EvidenceStatus::AwaitingHumanValidation => "awaiting human validation",
            EvidenceStatus::HumanValidated => "human validated",
            EvidenceStatus::Refuted => "refuted",
        }
    }
}

/// Chain state by decision 5. `evaluate` does not change: this analysis is separate —
/// it is about the person's decision, not the verdict of the run, and the recalculation of the verdict here
/// would choose the side in an open debate (F-2026-09-29-20).
///
/// Human `Validation` — only that one, `subject` is not equal to the fixture tag.
///
/// `Refuted` is checked FIRST: the discredited chain remains `Refuted`, even
/// if it has an attestation or human `Validation`, — acceptance
/// denied invalid, and an empty chain without an attestation should
/// look like «nothing to present».
pub fn evidence_status(chain: &[EvidenceEntry]) -> EvidenceStatus {
    if chain
        .iter()
        .any(|entry| entry.kind == EvidenceKind::Refuted)
    {
        return EvidenceStatus::Refuted;
    }
    if !chain
        .iter()
        .any(|entry| entry.kind == EvidenceKind::ToolAttestation)
    {
        return EvidenceStatus::Unattested;
    }
    if chain.iter().any(is_human_validation) {
        EvidenceStatus::HumanValidated
    } else {
        EvidenceStatus::AwaitingHumanValidation
    }
}

/// Is it human `Validation`. The decision must be explicit: record without
/// `task_id` or with empty (including whitespace) `subject` — this is not a solution, but
/// its absence, and she cannot promote the status (Law 6). The fixture is marked
/// `FIXTURE_VALIDATION_LABEL` and the human's decision is not: otherwise the test would have
/// done itself for acceptance (Solution 5).
fn is_human_validation(entry: &EvidenceEntry) -> bool {
    entry.kind == EvidenceKind::Validation
        && !entry.task_id.trim().is_empty()
        && !entry.command.trim().is_empty()
        && entry.command != FIXTURE_VALIDATION_LABEL
}

/// The first index of the record of the needed type, `None` — no package. Separate `Option`, not
/// `0`: an absent link should not appear as a link at the beginning of the chain.
fn first_index(chain: &[EvidenceEntry], kind: EvidenceKind) -> Option<usize> {
    chain.iter().position(|entry| entry.kind == kind)
}

/// Solution for the stage gate: run plus chain, from which it is extracted.
///
/// `RunOutcome.verdict` Reads AS GIVEN and is not re-counted: runner and
/// `validity_gate.py` Diverged in the predicate of the stop (F-2026-09-29-20), and
/// Re-counting inside the gate silently would choose the side in the open debate.
pub fn evaluate(outcome: &RunOutcome, chain: &[EvidenceEntry]) -> GateResult {
    let mut missing: Vec<String> = Vec::new();
    // Refutation — a clear negative decision, not the absence of attestation:
    // reporting on it as «not ToolAttestation» would result in «someone»,
    // refuted» for «no one responded» (Law 6). The return is made BEFORE checks
    // certifications/validations/order/integrity, so that the refuted chain
    // does not become either pass or «waiting for a person» by default.
    if let Some(entry) = chain
        .iter()
        .find(|entry| entry.kind == EvidenceKind::Refuted)
    {
        missing.push(format!("refuted: {}", entry.command));
        return GateResult {
            passed: false,
            missing,
            verified: chain.len() as u64,
            chain_tail_hash: chain_tail(chain),
        };
    }
    // Each missing condition gives its own line, not a single 'invalid' line:
    // Merged reasons are indistinguishable from one unbroken reason, and the investigation gets
    // a fabricated answer (Law 6).
    if !chain
        .iter()
        .any(|entry| entry.kind == EvidenceKind::ToolAttestation)
    {
        missing.push(
            "no ToolAttestation: the tool did not run, and model text is not proof (law 1)"
                .to_owned(),
        );
    }
    if !chain
        .iter()
        .any(|entry| entry.kind == EvidenceKind::Validation)
    {
        missing.push(
            "no Validation: nobody checked the ToolAttestation, and a result that looks valid is not verified"
                .to_owned(),
        );
    }
    // Order is checked only for those elements that ARE: missing
    // Element is already named above, and there should be no second reason for it to exist.
    let claim_at = first_index(chain, EvidenceKind::ModelClaim);
    let tool_at = first_index(chain, EvidenceKind::ToolAttestation);
    let validation_at = first_index(chain, EvidenceKind::Validation);
    let out_of_order = match (claim_at, tool_at, validation_at) {
        (Some(claim), Some(tool), Some(validation)) => claim >= tool || tool >= validation,
        (None, Some(tool), Some(validation)) => tool >= validation,
        _ => false,
    };
    if out_of_order {
        missing.push(
            "the chain order is violated: expected ModelClaim → ToolAttestation → Validation"
                .to_owned(),
        );
    }
    // Each PRESENT element is obligated to carry a digest: empty `result_hash` —
    // This is not 'unknown result', but an element that confirms nothing.
    for entry in chain {
        if entry.result_hash.is_empty() {
            missing.push(format!(
                "entry {} has no digest: result_hash is empty",
                entry.id
            ));
        }
        if entry.command.is_empty() {
            match entry.kind {
                EvidenceKind::ToolAttestation => missing.push(
                    "ToolAttestation without a command: the recorded run is not named".to_owned(),
                ),
                EvidenceKind::Validation => missing
                    .push("Validation without a subject: the decision is not named".to_owned()),
                EvidenceKind::ModelClaim => {}
                // Refuted here does not come: refutation returns denial above.
                // Branch is empty just for exhaustive match.
                EvidenceKind::Refuted => {}
            }
        }
        // Binding is part of the evidence, not an ornament: attestation without
        // No reason to check recipes, policies, or commits. For other types
        // `None` remains clearly 'inapplicable' (law 6).
        if entry.kind == EvidenceKind::ToolAttestation {
            if entry.recipe_digest.is_none() {
                missing.push(
                    "ToolAttestation without recipe_digest: the binding to the recipe is not named"
                        .to_owned(),
                );
            }
            if entry.policy_digest.is_none() {
                missing.push(
                    "ToolAttestation without policy_digest: the binding to the policy is not named"
                        .to_owned(),
                );
            }
            if entry.commit_sha.is_none() {
                missing.push(
                    "ToolAttestation without commit_sha: the binding to the commit is not named"
                        .to_owned(),
                );
            }
        }
    }
    if outcome.verdict != Verdict::Valid {
        // The verdict name is printed, but the decision is not recalculated: debate on suitability
        // The run closes INFRA-03, and the recalculation here would choose the side for it.
        missing.push(format!(
            "the run verdict {:?} is not Valid: the runner decides whether a run is valid, not the gate",
            outcome.verdict
        ));
    }
    GateResult {
        passed: missing.is_empty(),
        missing,
        verified: chain.len() as u64,
        chain_tail_hash: chain_tail(chain),
    }
}

/// Tail of the chain: SHA-256 of the previous tail and the content of the record, hex in lowercase
/// Registry. Field `ts` Hash does not include: two identically assembled runs are obligated
/// give one tail, otherwise the divergence cannot be distinguished from substitution — checkability
/// Here uniqueness is more important.
fn chain_tail(entries: &[EvidenceEntry]) -> String {
    let mut tail = sha256_hex(CHAIN_TAIL_SEED.as_bytes());
    for entry in entries {
        let mut hasher = Sha256::new();
        hasher.update(tail.as_bytes());
        for field in [
            entry.id.as_str(),
            entry.task_id.as_str(),
            kind_name(entry.kind),
            entry.command.as_str(),
            entry.result_hash.as_str(),
        ] {
            // Length goes before the field: clipping without it does not distinguish ("a","bc") from
            // ("ab","c"), this is two different chains with one tail.
            hasher.update((field.len() as u64).to_be_bytes());
            hasher.update(field.as_bytes());
        }
        hash_optional_text(
            &mut hasher,
            entry.recipe_digest.as_ref().map(|digest| digest.0.as_str()),
        );
        hash_optional_text(
            &mut hasher,
            entry.policy_digest.as_ref().map(|digest| digest.0.as_str()),
        );
        hash_optional_text(
            &mut hasher,
            entry
                .model_fingerprint
                .as_ref()
                .map(|fingerprint| fingerprint.0.as_str()),
        );
        hash_optional_text(
            &mut hasher,
            entry.commit_sha.as_ref().map(|sha| sha.0.as_str()),
        );
        tail = format!("{:x}", hasher.finalize());
    }
    tail
}

/// Hash of optional binding: marker of presence, then length, then value.
/// `None` (marker 0) and `Some("")` (marker 1, length 0) must differ:
/// otherwise, the absence of binding and empty binding would converge into one tail.
fn hash_optional_text(hasher: &mut Sha256, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update([1u8]);
            hasher.update((text.len() as u64).to_be_bytes());
            hasher.update(text.as_bytes());
        }
        None => {
            hasher.update([0u8]);
            hasher.update(0u64.to_be_bytes());
        }
    }
}

/// The name of the record type in the tail is the same as in AttestationGate and serialization
/// contract: its own name would diverge from the contract, and records of different types would converge
/// into one.
fn kind_name(kind: EvidenceKind) -> &'static str {
    match kind {
        EvidenceKind::ModelClaim => "ModelClaim",
        EvidenceKind::ToolAttestation => "ToolAttestation",
        EvidenceKind::Validation => "Validation",
        EvidenceKind::Refuted => "Refuted",
    }
}

/// SHA-256 in hex lowercase. Crate from `[workspace.dependencies]`, not
/// `DefaultHasher`: it changes between versions of rustc and provides 64 bits — in the chain
/// This is a clear sign of substitution, which was not present.
fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
