//! V1/v03b: bindings evidence are visible in the chain of checks.
//!
//! A binding that cannot be replaced is not bound at all. Therefore
//! `recipe_digest`, `policy_digest` and `commit_sha` it enters the tail of the chain:
//! Any replacement of it must give another tail. Absence of binding
//! `ToolAttestation` The refusal, not a silent "no need for binding".
//! (Law 6). `None` It is clear that it is not applicable to other types of records.

use stellwerk_core::contract::{CommitSha, PolicyDigest, RecipeDigest};
use stellwerk_task::evidence::{
    evaluate, model_claim, tool_attestation, validation, EvidenceEntry,
};
use stellwerk_task::runner::{RunOutcome, StopReason, Verdict};

const TASK: &str = "v03b-vertical";
/// The time is fixed: the tail does not depend on time, otherwise the discrepancy cannot be distinguished.
/// It is clear that bindings are non-zero and distinguishable: the substitution must differ from the original value, not just randomly coincide.
const TS: &str = "2026-11-03T00:00:00Z";
const TEST_CMD: &str = "cargo test -p stellwerk-cli --test vertical_v3";
/// Bindings are non-zero and distinguishable: the substitution must differ from the original value, not just randomly coincide.
/// Given: a closed chain with non-zero bindings for testing.
const RECIPE: &str = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const POLICY: &str = "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const COMMIT: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn outcome() -> RunOutcome {
    RunOutcome {
        stop_reason: StopReason::Stop,
        tool_steps: 2,
        turns: 3,
        total_input_tokens: 1_000,
        verdict: Verdict::Valid,
    }
}

/// Chain `ModelClaim → ToolAttestation → Validation`, where the
/// attestation is bound to all three fields. Other bindings remain `None`:
/// The package requirement relates to the attestation, not to each type of record.
fn chain() -> Vec<EvidenceEntry> {
    let mut tool = tool_attestation(TASK, "e-tool", TEST_CMD, "h-tool", TS);
    tool.recipe_digest = Some(RecipeDigest(RECIPE.to_owned()));
    tool.policy_digest = Some(PolicyDigest(POLICY.to_owned()));
    tool.commit_sha = Some(CommitSha(COMMIT.to_owned()));
    vec![
        model_claim(TASK, "e-claim", "h-claim", TS),
        tool,
        validation(TASK, "e-validation", TEST_CMD, "h-tool", TS),
    ]
}

fn replace_binding(chain: &mut [EvidenceEntry], field: &str, value: Option<&str>) {
    let tool = chain
        .iter_mut()
        .find(|entry| entry.id == "e-tool")
        .expect("The fixture contains evidence.");
    match field {
        "recipe_digest" => tool.recipe_digest = value.map(|v| RecipeDigest(v.to_owned())),
        "policy_digest" => tool.policy_digest = value.map(|v| PolicyDigest(v.to_owned())),
        "commit_sha" => tool.commit_sha = value.map(|v| CommitSha(v.to_owned())),
        other => panic!("Unknown binding field: {other}"),
    }
}

#[test]
fn tampered_digest_breaks_binding() {
    // When/Then: each field substitution must yield a different tail.
    let base = evaluate(&outcome(), &chain());
    assert!(
        base.passed,
        "The entire chain of bindings must close the gate: {:?}",
        base.missing
    );

    // When there are no bindings at all — this is a named refusal, not "no need for binding".
    for field in ["recipe_digest", "policy_digest", "commit_sha"] {
        let mut tampered = chain();
        replace_binding(&mut tampered, field, Some("tampered"));
        let gate = evaluate(&outcome(), &tampered);
        assert_ne!(
            base.chain_tail_hash, gate.chain_tail_hash,
            "Substitution {field} It must change the tail to be visible to the check:"
        );
    }

    // When there are no bindings at all — this is a named refusal, not "no need for binding".
    for field in ["recipe_digest", "policy_digest", "commit_sha"] {
        let mut missing = chain();
        replace_binding(&mut missing, field, None);
        let gate = evaluate(&outcome(), &missing);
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
