//! Evidence v2: explicit policy identity, explicit unknown attestation, and a
//! deterministic v1 adapter.
//!
//! Imports go through the public crate API (`stellwerk_task::evidence_v2`) so the
//! tests exercise exactly what downstream callers get, not a private copy.

use std::collections::BTreeMap;

use serde_json::json;
use stellwerk_task::evidence_v2::{
    attestation_state, from_v1_json, AttestationState, EvidenceKindV2, EvidenceV2, EvidenceV2Error,
    HashHex, PolicyRefV2, PolicyState, UnclassifiedReason,
};

const TASK: &str = "t-evidence-v2";
const TS: &str = "2026-12-12T00:00:00Z";
const CMD: &str = "cargo test -p stellwerk-task --test evidence_v2";
const HASH: &str = "1111111111111111111111111111111111111111111111111111111111111111";
const POLICY_DIGEST: &str = "2222222222222222222222222222222222222222222222222222222222222222";
const POLICY_ID: &str = "stellwerk-default";
const RULE_ID: &str = "r5-irreversible";
const REASON: &str = "irreversible_destruction";

fn hash(raw: &str) -> HashHex {
    HashHex::parse(raw).expect("fixture hash is a valid lowercase sha256")
}

fn classified() -> PolicyState {
    PolicyState::Classified(PolicyRefV2 {
        policy_id: POLICY_ID.to_owned(),
        version: 1,
        digest: hash(POLICY_DIGEST),
        rule_id: RULE_ID.to_owned(),
        reason_code: REASON.to_owned(),
    })
}

fn unclassified() -> PolicyState {
    PolicyState::Unclassified {
        reason: UnclassifiedReason::Missing,
    }
}

/// A complete v1 JSON record plus two keys v1 does not know. The extra keys are
/// what the adapter must preserve.
fn v1_json(policy_digest: serde_json::Value) -> serde_json::Value {
    json!({
        "id": "e-1",
        "task_id": TASK,
        "kind": "ToolAttestation",
        "command": CMD,
        "result_hash": HASH,
        "ts": TS,
        "recipe_digest": "sha256:recipe-digest",
        "policy_digest": policy_digest,
        "model_fingerprint": "fp-model",
        "commit_sha": "abc123",
        "custom_trace": {"z": 1, "a": 2},
        "trace_id": "t-9"
    })
}

fn record(kind: EvidenceKindV2, id: &str, command: &str, policy: PolicyState) -> EvidenceV2 {
    EvidenceV2 {
        id: id.to_owned(),
        task_id: TASK.to_owned(),
        kind,
        command: command.to_owned(),
        result_hash: hash(HASH),
        ts: TS.to_owned(),
        policy,
        recipe_digest: None,
        model_fingerprint: None,
        commit_sha: None,
        extra: BTreeMap::new(),
    }
}

fn base_record() -> EvidenceV2 {
    record(EvidenceKindV2::ToolAttestation, "e-det", CMD, classified())
}

#[test]
fn all_three_kinds_carry_an_explicit_policy() {
    let records = [
        record(EvidenceKindV2::ModelClaim, "e-1", "", classified()),
        record(EvidenceKindV2::ToolAttestation, "e-2", CMD, classified()),
        record(
            EvidenceKindV2::Validation,
            "e-3",
            "owner accepted",
            classified(),
        ),
    ];
    assert_eq!(records[0].kind, EvidenceKindV2::ModelClaim);
    assert_eq!(records[1].kind, EvidenceKindV2::ToolAttestation);
    assert_eq!(records[2].kind, EvidenceKindV2::Validation);
    for entry in &records {
        assert_eq!(entry.policy, classified());
    }
}

#[test]
fn absent_policy_is_unclassified_never_a_fabricated_policy() {
    let record = record(EvidenceKindV2::ToolAttestation, "e-1", CMD, unclassified());
    assert_eq!(record.policy, unclassified());
}

#[test]
fn missing_attestation_is_unknown_not_success_or_failure() {
    let claim = record(EvidenceKindV2::ModelClaim, "e-1", "", classified());
    let validation = record(
        EvidenceKindV2::Validation,
        "e-2",
        "owner accepted",
        classified(),
    );
    assert_eq!(
        attestation_state(&[claim, validation]),
        AttestationState::Unknown
    );
    assert_eq!(attestation_state(&[]), AttestationState::Unknown);

    let attestation = record(EvidenceKindV2::ToolAttestation, "e-3", CMD, unclassified());
    assert_eq!(
        attestation_state(&[attestation]),
        AttestationState::Attested {
            policy: unclassified()
        }
    );
}

#[test]
fn malformed_hash_is_a_typed_error() {
    let parse = HashHex::parse("not-a-sha256").expect_err("malformed hash must be rejected");
    assert!(matches!(
        parse,
        EvidenceV2Error::MalformedHash { field: "hash", .. }
    ));

    let mut value = v1_json(json!(null));
    value["result_hash"] = json!("not-a-sha256");
    let adapter = from_v1_json(&value).expect_err("malformed result_hash must be rejected");
    assert!(matches!(
        adapter,
        EvidenceV2Error::MalformedHash {
            field: "result_hash",
            ..
        }
    ));
}

#[test]
fn v1_adapter_round_trips_known_fields_and_preserves_extras() {
    let v1 = v1_json(json!(null));
    let v2 = from_v1_json(&v1).expect("v1 json is valid");
    assert_eq!(v2.id, "e-1");
    assert_eq!(v2.task_id, TASK);
    assert_eq!(v2.kind, EvidenceKindV2::ToolAttestation);
    assert_eq!(v2.command, CMD);
    assert_eq!(v2.result_hash.as_str(), HASH);
    assert_eq!(v2.ts, TS);
    assert_eq!(v2.recipe_digest.as_deref(), Some("sha256:recipe-digest"));
    assert_eq!(v2.model_fingerprint.as_deref(), Some("fp-model"));
    assert_eq!(v2.commit_sha.as_deref(), Some("abc123"));
    assert_eq!(v2.policy, unclassified());
    assert_eq!(v2.extra.len(), 2);
    assert_eq!(v2.extra.get("trace_id"), Some(&json!("t-9")));
    assert_eq!(v2.extra.get("custom_trace"), Some(&json!({"z": 1, "a": 2})));

    let bytes = serde_json::to_vec(&v2).expect("v2 serializes");
    let back: EvidenceV2 = serde_json::from_slice(&bytes).expect("v2 round-trips");
    assert_eq!(back, v2);
    assert_eq!(serde_json::to_vec(&back).expect("v2 serializes"), bytes);
}

#[test]
fn v1_policy_digest_is_preserved_but_never_promoted_to_a_policy_ref() {
    let valid = from_v1_json(&v1_json(json!(POLICY_DIGEST))).expect("valid digest");
    assert_eq!(
        valid.policy,
        PolicyState::DigestOnly {
            digest: hash(POLICY_DIGEST)
        }
    );

    let blank = from_v1_json(&v1_json(json!("   "))).expect("blank digest");
    assert_eq!(
        blank.policy,
        PolicyState::Unclassified {
            reason: UnclassifiedReason::Blank
        }
    );

    let malformed = from_v1_json(&v1_json(json!("sha256:not-hex"))).expect("malformed digest");
    assert_eq!(
        malformed.policy,
        PolicyState::Unclassified {
            reason: UnclassifiedReason::Malformed
        }
    );
}

#[test]
fn serialization_is_deterministic_including_extra_fields() {
    let mut first = BTreeMap::new();
    first.insert("z_extra".to_owned(), json!({"b": 2, "a": 1}));
    first.insert("a_extra".to_owned(), json!([3, 1, 2]));
    let mut second = BTreeMap::new();
    second.insert("a_extra".to_owned(), json!([3, 1, 2]));
    second.insert("z_extra".to_owned(), json!({"b": 2, "a": 1}));

    let left = EvidenceV2 {
        extra: first,
        ..base_record()
    };
    let right = EvidenceV2 {
        extra: second,
        ..base_record()
    };

    let left_bytes = serde_json::to_vec(&left).expect("v2 serializes");
    let right_bytes = serde_json::to_vec(&right).expect("v2 serializes");
    assert_eq!(left_bytes, right_bytes);
    assert_eq!(
        serde_json::to_vec(&left).expect("v2 serializes"),
        left_bytes
    );

    let text = String::from_utf8(left_bytes).expect("serialized v2 is utf-8");
    let a_at = text.find("\"a_extra\"").expect("a_extra is serialized");
    let z_at = text.find("\"z_extra\"").expect("z_extra is serialized");
    assert!(a_at < z_at, "extra keys must be ordered, got: {text}");
}
