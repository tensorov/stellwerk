//! RED M2/packet-12b: what is considered evidence, and what is not.
//!
//! Four scenarios, and each one fails on its own. Single. `ModelClaim` , therefore it is.
//! It proves nothing — the law 1: "ready" is `ToolAttestation`, not the text of the model.
//! Absent conditions yield DISTINCT lines in `missing`: a merged cause
//! identical to one unbroken (law 6). Order must be preserved. Tail
//! reproducible — otherwise, the difference cannot be distinguished from a result substitution.
//!
//! GREEN N1/packet-07: records are collected ONLY by constructors. Test.
//! `Validation` It is not considered accepted even if marked with a fixture tag and a human solution.
//! (solution 5).
//!
//! The import goes through the public API of the key, not the one who would have collected a second copy of the contract types and the discrepancy would be found in the other code. `#[path]`: The second copy of the contract types would have been collected.
//! The discrepancy would have been found in the other code.

use sha2::{Digest, Sha256};
use stellwerk_core::contract::{CommitSha, PolicyDigest, RecipeDigest};
use stellwerk_task::evidence::{
    evaluate, evidence_status, model_claim, refutation_entry, tool_attestation, validation,
    EvidenceEntry, EvidenceKind, EvidenceStatus, RefutationError, CHAIN_TAIL_PENDING,
    FIXTURE_VALIDATION_LABEL,
};
use stellwerk_task::runner::{RunOutcome, StopReason, Verdict};

const TASK: &str = "t-evidence";
/// The time is fixed: the time within the tail would make the test non-reproducible, and
/// the chain that cannot be reproduced does not verify anything.
const TS: &str = "2026-09-29T00:00:00Z";
const TEST_CMD: &str = "cargo test -p stellwerk-task --test evidence";
/// The human decision-making process: who and what decided. It is recorded in `command` records
/// `Validation` Add a field "who checked" separately. `EvidenceEntry` There is no such field.
const HUMAN_SUBJECT: &str = "owner reviewed the diff and accepted";
/// Bindings fixtures are non-null: `None` and an empty string should not join into one
/// tail, so the test should see the real value, not the absence.
const RECIPE: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
const POLICY: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
const COMMIT: &str = "3333333333333333333333333333333333333333";

/// Bind the evidence to the recipe, policy, and commit. `None` remains
/// in an isolated state: constructors fill it, testers add them
/// binding explicitly, otherwise it would be indistinguishable from "not applicable".
fn bound(mut entry: EvidenceEntry) -> EvidenceEntry {
    entry.recipe_digest = Some(RecipeDigest(RECIPE.to_owned()));
    entry.policy_digest = Some(PolicyDigest(POLICY.to_owned()));
    entry.commit_sha = Some(CommitSha(COMMIT.to_owned()));
    entry
}

fn replace_binding(chain: &mut [EvidenceEntry], field: &str, value: Option<&str>) {
    let tool = chain
        .iter_mut()
        .find(|entry| entry.kind == EvidenceKind::ToolAttestation)
        .expect("Fixture contains ToolAttestation");
    match field {
        "recipe_digest" => tool.recipe_digest = value.map(|v| RecipeDigest(v.to_owned())),
        "policy_digest" => tool.policy_digest = value.map(|v| PolicyDigest(v.to_owned())),
        "commit_sha" => tool.commit_sha = value.map(|v| CommitSha(v.to_owned())),
        other => panic!("Unknown binding field: {other}"),
    }
}

fn outcome(verdict: Verdict) -> RunOutcome {
    RunOutcome {
        stop_reason: StopReason::Stop,
        tool_steps: 2,
        turns: 3,
        total_input_tokens: 1_000,
        verdict,
    }
}

fn claim(id: &str, result_hash: &str) -> EvidenceEntry {
    model_claim(TASK, id, result_hash, TS)
}

/// Chain of one entry: length one, evidence zero.
fn claim_only() -> Vec<EvidenceEntry> {
    vec![claim("e-1", "h-claim")]
}

/// Two lines instead of one: the number of records does not replace evidence, and without
/// `ToolAttestation`/`Validation`, there are two conditions.
fn claims_only() -> Vec<EvidenceEntry> {
    vec![claim("e-1", "h-claim"), claim("e-2", "h-claim-2")]
}

/// Validation confirms what no one has produced: its `result_hash` points to
/// the `ModelClaim` hash, not the `ToolAttestation`, and looks convincing.
fn validated_without_attestation() -> Vec<EvidenceEntry> {
    vec![
        claim("e-1", "h-claim"),
        validation(TASK, "e-2", TEST_CMD, "h-claim", TS),
    ]
}

/// Chain with proof: proof exists, validation is absent.
fn attested() -> Vec<EvidenceEntry> {
    vec![
        claim("e-1", "h-claim"),
        bound(tool_attestation(TASK, "e-2", TEST_CMD, "h-tool", TS)),
    ]
}

/// Same chain plus validation. Different from `attested` exactly one line, and
/// the tail must see it.
fn attested_and_validated() -> Vec<EvidenceEntry> {
    let mut chain = attested();
    chain.push(validation(TASK, "e-3", TEST_CMD, "h-tool", TS));
    chain
}

/// Chain with human validation: the decision subject is not a fixture marker.
fn attested_and_human_validated() -> Vec<EvidenceEntry> {
    let mut chain = attested();
    chain.push(validation(TASK, "e-human", HUMAN_SUBJECT, "h-tool", TS));
    chain
}

/// All three types are present, but the evidence is earlier than the model's assertion.
/// The presence of links does not replace their order: rearranging the evidence
/// is another chain.
fn wrong_order() -> Vec<EvidenceEntry> {
    vec![
        bound(tool_attestation(TASK, "e-tool", TEST_CMD, "h-tool", TS)),
        claim("e-claim", "h-claim"),
        validation(TASK, "e-validation", TEST_CMD, "h-tool", TS),
    ]
}

fn assert_entry(
    entry: &EvidenceEntry,
    id: &str,
    kind: EvidenceKind,
    command: &str,
    result_hash: &str,
) {
    assert_eq!(entry.id, id, "Record ID");
    assert_eq!(entry.task_id, TASK, "Record Task");
    assert_eq!(entry.kind, kind, "Record Type");
    assert_eq!(entry.command, command, "Record Command");
    assert_eq!(entry.result_hash, result_hash, "Result hash");
    assert_eq!(entry.ts, TS, "Recording time");
}

#[test]
fn lone_model_claim_is_not_proof() {
    let gate = evaluate(&outcome(Verdict::Valid), &claim_only());
    assert!(
        !gate.passed,
        "Model verification does not verify itself: Law 1 requires ToolAttestation, not the model's text"
    );
}

#[test]
fn two_absent_conditions_give_two_reasons() {
    let gate = evaluate(&outcome(Verdict::Valid), &claims_only());
    assert!(
        !gate.passed,
        "Two ModelClaim entries — still zero evidence, chain length does not replace"
    );
    assert_eq!(
        gate.missing.len(),
        2,
        "For each missing condition, not a single, flattened: {:?}",
        gate.missing
    );
    let mut uniq = gate.missing.clone();
    uniq.sort();
    uniq.dedup();
    assert_eq!(
        uniq.len(),
        2,
        "Mixed reasons indistinguishable from one unbroken (Law 6): {:?}",
        gate.missing
    );
    assert!(
        gate.missing.iter().all(|reason| !reason.trim().is_empty()),
        "Empty reason string means \"not counted\", and such a state has no evidence: {:?}",
        gate.missing
    );
}

#[test]
fn validation_without_tool_attestation_does_not_pass() {
    let gate = evaluate(&outcome(Verdict::Valid), &validated_without_attestation());
    assert!(
        !gate.passed,
        "Validation, confirming nonexistent evidence, does not prove anything: \
         Even if its result_hash looks convincing"
    );
    assert_eq!(
        gate.missing.len(),
        1,
        "Validation condition executes — exactly one is missing, two causes collapse: \
         One would have false completeness: {:?}",
        gate.missing
    );
}

#[test]
fn correct_order_closes_the_gate() {
    let gate = evaluate(&outcome(Verdict::Valid), &attested_and_validated());
    assert!(
        gate.passed,
        "The chain of ModelClaim → ToolAttestation → Validation must close the gate. {:?}",
        gate.missing
    );
    assert!(
        gate.missing.is_empty(),
        "A closed gate has no reasons for refusal. {:?}",
        gate.missing
    );
}

#[test]
fn wrong_order_is_refused_and_names_the_expected_order() {
    let gate = evaluate(&outcome(Verdict::Valid), &wrong_order());
    assert!(
        !gate.passed,
        "All three types are present, but swapping the links is another chain. {:?}",
        gate.missing
    );
    assert!(
        gate.missing
            .iter()
            .any(|reason| reason.contains("ModelClaim")
                && reason.contains("ToolAttestation")
                && reason.contains("Validation")),
        "The reason must specify the expected order, not just \"incorrect\". {:?}",
        gate.missing
    );
    assert!(
        gate.missing.iter().all(|reason| !reason.trim().is_empty()),
        "A blank reason means \"didn't count\". {:?}",
        gate.missing
    );
}

#[test]
fn tool_attestation_without_command_is_refused() {
    let chain = vec![
        claim("e-1", "h-claim"),
        bound(tool_attestation(TASK, "e-2", "", "h-tool", TS)),
        validation(TASK, "e-3", TEST_CMD, "h-tool", TS),
    ];
    let gate = evaluate(&outcome(Verdict::Valid), &chain);
    assert!(
        !gate.passed,
        "An attestation without a command doesn't name the recorded run. {:?}",
        gate.missing
    );
    assert!(
        gate.missing.iter().any(|reason| reason.contains("command")),
        "An refusal must name a blank command, not silence. {:?}",
        gate.missing
    );
    assert!(
        gate.missing.iter().all(|reason| !reason.trim().is_empty()),
        "A blank reason means \"didn't count\". {:?}",
        gate.missing
    );
}

#[test]
fn present_entry_without_digest_is_refused() {
    let chain = vec![
        claim("e-1", ""),
        bound(tool_attestation(TASK, "e-2", TEST_CMD, "h-tool", TS)),
        validation(TASK, "e-3", TEST_CMD, "h-tool", TS),
    ];
    let gate = evaluate(&outcome(Verdict::Valid), &chain);
    assert!(
        !gate.passed,
        "A link without a digest doesn't attest that the result hasn't been tampered with. {:?}",
        gate.missing
    );
    assert!(
        gate.missing
            .iter()
            .any(|reason| reason.contains("digest") && reason.contains("e-1")),
        "An refusal must name a record without a digest. {:?}",
        gate.missing
    );
    assert!(
        gate.missing.iter().all(|reason| !reason.trim().is_empty()),
        "A blank reason means \"didn't count\". {:?}",
        gate.missing
    );
}

#[test]
fn chain_tail_is_reproducible_and_follows_the_chain() {
    let run = outcome(Verdict::Valid);
    let once = evaluate(&run, &attested());
    let twice = evaluate(&run, &attested());
    assert_eq!(
        once.chain_tail_hash, twice.chain_tail_hash,
        "Two identical chains must give one tail; otherwise, there's a discrepancy. \
         cannot distinguish from substitution"
    );
    assert_ne!(
        once.chain_tail_hash, CHAIN_TAIL_PENDING,
        "dummy, given as tail, — convincing evidence, which is not real"
    );
    let longer = evaluate(&run, &attested_and_validated());
    assert_ne!(
        once.chain_tail_hash, longer.chain_tail_hash,
        "tail must depend on the composition of the chain: otherwise, added record is not visible behind it"
    );
}

#[test]
fn chain_tail_distinguishes_entry_kinds() {
    let run = outcome(Verdict::Valid);
    let claim = model_claim(TASK, "e-1", "h", TS);
    let tool = bound(tool_attestation(TASK, "e-1", "", "h", TS));
    let claim_tail = evaluate(&run, &[claim]).chain_tail_hash;
    let tool_tail = evaluate(&run, &[tool]).chain_tail_hash;
    assert_ne!(
        claim_tail, tool_tail,
        "record type must enter the tail: otherwise, ModelClaim and ToolAttestation \
         with identical other fields, they will converge into one tail"
    );
}

#[test]
fn tool_attestation_bindings_are_required_and_tamper_sensitive() {
    let run = outcome(Verdict::Valid);
    let base = evaluate(&run, &attested_and_validated());
    assert!(
        base.passed,
        "The entire chain of bindings must close the gate: {:?}",
        base.missing
    );

    for field in ["recipe_digest", "policy_digest", "commit_sha"] {
        let mut tampered = attested_and_validated();
        replace_binding(&mut tampered, field, Some("tampered"));
        let gate = evaluate(&run, &tampered);
        assert_ne!(
            base.chain_tail_hash, gate.chain_tail_hash,
            "Substitution {field} It must change the tail to be visible to the check:"
        );
        assert!(
            gate.passed,
            "replaced, but present value is not returned: {:?}",
            gate.missing
        );
    }

    for field in ["recipe_digest", "policy_digest", "commit_sha"] {
        let mut missing = attested_and_validated();
        replace_binding(&mut missing, field, None);
        let gate = evaluate(&run, &missing);
        assert!(
            !gate.passed,
            "ToolAttestation without {field} does not close the gate: {:?}",
            gate.missing
        );
        assert!(
            gate.missing
                .iter()
                .any(|reason| reason.contains("ToolAttestation") && reason.contains(field)),
            "The refusal must name the missing field: {field}: {:?}",
            gate.missing
        );
    }
}

#[test]
fn absent_and_empty_binding_have_different_tails() {
    let run = outcome(Verdict::Valid);
    let mut absent = attested_and_validated();
    replace_binding(&mut absent, "recipe_digest", None);
    let mut empty = attested_and_validated();
    replace_binding(&mut empty, "recipe_digest", Some(""));
    assert_ne!(
        evaluate(&run, &absent).chain_tail_hash,
        evaluate(&run, &empty).chain_tail_hash,
        "None and Some(\"\") — different states: without a marker, they would converge into one tail"
    );
}

#[test]
fn empty_chain_tail_is_a_real_digest_not_a_placeholder() {
    let gate = evaluate(&outcome(Verdict::Valid), &[]);
    assert_ne!(
        gate.chain_tail_hash, CHAIN_TAIL_PENDING,
        "dummy given as tail — evidence which was not considered"
    );
    assert_eq!(
        gate.chain_tail_hash.len(),
        64,
        "genesis tail — SHA-256 in hex, not guess: {:?}",
        gate.chain_tail_hash
    );
    assert!(
        gate.chain_tail_hash.chars().all(|c| c.is_ascii_hexdigit()),
        "tail - lowercase hex {:?}",
        gate.chain_tail_hash
    );
}

#[test]
fn constructors_set_every_field() {
    let cause = claim("e-1", "h-claim");
    assert_entry(&cause, "e-1", EvidenceKind::ModelClaim, "", "h-claim");

    let tool = tool_attestation(TASK, "e-2", TEST_CMD, "h-tool", TS);
    assert_entry(
        &tool,
        "e-2",
        EvidenceKind::ToolAttestation,
        TEST_CMD,
        "h-tool",
    );

    let human = validation(TASK, "e-3", HUMAN_SUBJECT, "h-tool", TS);
    assert_entry(
        &human,
        "e-3",
        EvidenceKind::Validation,
        HUMAN_SUBJECT,
        "h-tool",
    );
}

#[test]
fn tool_attestation_records_the_factual_verification() {
    let tool = tool_attestation(TASK, "e-tool", TEST_CMD, "h-tool", TS);
    assert_eq!(tool.kind, EvidenceKind::ToolAttestation);
    assert_eq!(
        tool.command, TEST_CMD,
        "recorded start is evidence: without the command, it's not an authentication"
    );
    assert_eq!(
        tool.result_hash, "h-tool",
        "fixed hash of the result, not \"function returned Ok\""
    );
    let cause = claim("e-claim", "h-claim");
    assert_eq!(
        cause.command, "",
        "ModelClaim doesn't carry commands: tool didn't start (law 1)"
    );
    assert_ne!(
        cause.kind,
        EvidenceKind::ToolAttestation,
        "model text doesn't transform into authentication"
    );
}

#[test]
fn only_the_constructors_mint_entries() {
    let source = include_str!("../src/evidence.rs");
    assert_eq!(
        source.matches("kind: EvidenceKind::").count(),
        4,
        "EvidenceEntry struct literal is assembled exactly in four constructors \
         fifth meeting point - second construction path"
    );
    for kind in ["ModelClaim", "ToolAttestation", "Validation", "Refuted"] {
        assert_eq!(
            source
                .matches(&format!("kind: EvidenceKind::{kind}"))
                .count(),
            1,
            "type {kind} it's exactly one constructor"
        );
    }
}

#[test]
fn refutation_entry_records_the_basis_and_the_hash_of_refuting_data() {
    let basis = "presented measurement is removed from another revision's stand";
    let refuting_data = "Re-run on review from commit: throughput reduced by 40%%";
    let entry = refutation_entry(TASK, "e-refuted", basis, refuting_data, TS)
        .expect("Named base and data accepted");
    let expected = format!("{:x}", Sha256::digest(refuting_data.as_bytes()));
    assert_eq!(entry.kind, EvidenceKind::Refuted, "Record type — Refuted");
    assert_eq!(
        entry.command, basis,
        "EvidenceEntry does not have a field for \"why\""
    );
    assert_eq!(
        entry.result_hash, expected,
        "result_hash — SHA-256 of refuting data, not the text of the evidence"
    );
    assert_eq!(
        entry.result_hash.len(),
        64,
        "Hash — SHA-256 in hex, not a \"denied\" tag"
    );
    assert!(
        entry.result_hash.chars().all(|c| c.is_ascii_hexdigit()),
        "Hash — Hexadecimal, lowercase {:?}",
        entry.result_hash
    );
    assert!(
        entry.recipe_digest.is_none(),
        "Human rebuttal is not tied to recipe: not attestation of start"
    );
    assert!(
        entry.policy_digest.is_none(),
        "Human rebuttal is not tied to policy"
    );
    assert!(
        entry.model_fingerprint.is_none(),
        "Human rebuttal is not tied to model"
    );
    assert!(
        entry.commit_sha.is_none(),
        "Human rebuttal is not tied to a commit."
    );
    assert_entry(&entry, "e-refuted", EvidenceKind::Refuted, basis, &expected);
}

#[test]
fn refutation_entry_rejects_an_empty_basis() {
    assert_eq!(
        refutation_entry(TASK, "e-refuted", "", "Rebuttal data", TS),
        Err(RefutationError::MissingBasis),
        "Rebuttal without basis is indistinguishable from refusal without reason (law 6)"
    );
}

#[test]
fn refutation_entry_rejects_empty_refuting_data() {
    assert_eq!(
        refutation_entry(TASK, "e-refuted", "Basis named", "", TS),
        Err(RefutationError::MissingRefutingData),
        "Rebuttal without reference to data cannot be verified, so it is not accepted."
    );
}

#[test]
fn refutation_entry_rejects_a_whitespace_only_basis() {
    assert_eq!(
        refutation_entry(TASK, "e-refuted", "   \t  ", "Rebuttal data", TS),
        Err(RefutationError::MissingBasis),
        "Whitespace — absence of basis, not basis (law 6)"
    );
}

#[test]
fn human_validation_accepts_the_chain() {
    let chain = attested_and_human_validated();
    assert_eq!(
        evidence_status(&chain),
        EvidenceStatus::HumanValidated,
        "Human Validation is an explicit decision, and only it makes the result accepted."
    );
    assert_eq!(
        EvidenceStatus::HumanValidated.label(),
        "human validated",
        "State of acceptance is read, not printed from emptiness."
    );
}

#[test]
fn chain_without_validation_waits_for_a_human_and_is_not_done() {
    let status = evidence_status(&attested());
    assert_eq!(
        status,
        EvidenceStatus::AwaitingHumanValidation,
        "Proof exists, but no human decision — the result waits for a human."
    );
    assert_eq!(status.label(), "awaiting human validation");
    assert_ne!(
        status,
        EvidenceStatus::HumanValidated,
        "Without Validation, the result is not accepted: absence of a decision and a decision that are not different should not be."
    );
    assert_ne!(
        status.label(),
        "Done",
        "Done is not declared until a human decides (decision 5)"
    );
    assert_eq!(
        evidence_status(&claim_only()),
        EvidenceStatus::Unattested,
        "Without ToolAttestation, there's nothing to wait for: it's not \"waiting for a person\", but \"presenting nothing\"."
    );
    assert_eq!(EvidenceStatus::Unattested.label(), "unattested");
}

#[test]
fn fixture_validation_is_labelled_and_not_a_human_decision() {
    let mut chain = attested();
    chain.push(validation(
        TASK,
        "e-fixture",
        FIXTURE_VALIDATION_LABEL,
        "h-tool",
        TS,
    ));
    let fixture = chain.last().expect("The record has been added.");
    assert_eq!(
        fixture.command, FIXTURE_VALIDATION_LABEL,
        "The fixture has been marked, not issued as a human decision."
    );
    assert!(
        fixture.command.contains("fixture"),
        "The tag reads as a fixture: {fixture:?}"
    );
    assert_eq!(
        evidence_status(&chain),
        EvidenceStatus::AwaitingHumanValidation,
        "The fixture is not a human decision: the test does not present itself as acceptance (decision 5)."
    );
}
