//! Tests for `decide` — the risk axis (R0-R5) and the data axis.
//!
//! RED: `decide` is a stub, so every test below fails while the suite compiles.
//! That is the intended state of M3/packet-03a.
//!
//! The order of rules is important: risk, then permissions, then data. `Deny` Any.
//! Otherwise `Ask` R2/R3/R4; otherwise `Allow`R5 — unconditional `Deny` (V1).
//!
//! This V2/V4 (`Unclassified`, interactivity, `Suspended`) lives in
//! `tests/gate_ask.rs` — see M3/packet-03b.

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::gate::{
    authorize_write, decide, CallDecision, CallRequest, ContentDigest, RequestRefusal,
    RequestedCall, Verdict,
};
use stellwerk_gateway::permission::ToolRisk;

fn binding(data_class: DataClass, retention: RetentionClass) -> ModelBinding {
    ModelBinding {
        id: "b".into(),
        provider: "neuraldeep".into(),
        model_id: "m".into(),
        data_class,
        retention,
        context_window: 200_000,
        max_output: 8_000,
        budget_tokens_per_task: 43_000,
    }
}

fn request() -> CallRequest {
    CallRequest {
        tool: "write_note".into(),
        module: "notes".into(),
        risk: ToolRisk::Classified(RiskClass::R0),
        caller: PolicyLevel::L2Contributor,
        data: DataClass::Public,
        model: binding(DataClass::Public, RetentionClass::FirstParty),
        interactive: true,
    }
}

/// The decision is taken only by risk and level.
fn risky(risk: RiskClass, caller: PolicyLevel) -> CallRequest {
    CallRequest {
        risk: ToolRisk::Classified(risk),
        caller,
        ..request()
    }
}

/// L5Owner deliberately: even the owner will not send `Personal` to a third party retention.
fn routed(data: DataClass, retention: RetentionClass) -> CallRequest {
    let model = binding(data, retention);
    CallRequest {
        data,
        caller: PolicyLevel::L5Owner,
        model,
        ..request()
    }
}

fn is_deny(v: &Verdict) -> bool {
    matches!(v, Verdict::Deny { .. })
}

#[test]
fn r0_at_l2_with_public_data_and_first_party_is_allow() {
    assert_eq!(decide(&request()), Verdict::Allow);
}

#[test]
fn r1_at_l0_is_deny_for_lacking_write_rights() {
    let v = decide(&risky(RiskClass::R1, PolicyLevel::L0Local));
    assert!(
        is_deny(&v),
        "R1 requires L2Contributor, L0Local has no write permissions: {v:?}"
    );
}

#[test]
fn r2_at_l2_is_deny_not_ask() {
    // R2 requires L3Maintainer, so the permission rule triggers earlier:
    // Otherwise, "would have asked L2 and denied" if L2 were the one to handle the network exit.
    let v = decide(&risky(RiskClass::R2, PolicyLevel::L2Contributor));
    assert!(is_deny(&v), "R2 requires L3Maintainer: {v:?}");
}

#[test]
fn r2_at_l3_is_ask() {
    assert_eq!(
        decide(&risky(RiskClass::R2, PolicyLevel::L3Maintainer)),
        Verdict::Ask
    );
}

#[test]
fn r3_at_l4_is_deny_after_adr_0002() {
    // After ADR-0002 R3 requires L5Owner: L4Admin to be insufficient.
    let v = decide(&risky(RiskClass::R3, PolicyLevel::L4Admin));
    assert!(is_deny(&v), "R3 requires L5Owner: {v:?}");
}

#[test]
fn r3_at_l5_is_ask_human_decides_secret_access() {
    assert_eq!(
        decide(&risky(RiskClass::R3, PolicyLevel::L5Owner)),
        Verdict::Ask
    );
}

#[test]
fn r4_at_l4_is_deny() {
    let v = decide(&risky(RiskClass::R4, PolicyLevel::L4Admin));
    assert!(is_deny(&v), "R4 requires L5Owner: {v:?}");
}

#[test]
fn r4_at_l5_is_ask_on_one_action_not_deny() {
    // V1: R4 is not an unconditional denial, but a question about one action.
    assert_eq!(
        decide(&risky(RiskClass::R4, PolicyLevel::L5Owner)),
        Verdict::Ask
    );
}

#[test]
fn r5_is_deny_at_l5_owner_too() {
    // V1: R5 is unconditional even for the owner — irreversible destruction is not delegated.
    // The agent never enters the Ask branch regardless of level.
    let v = decide(&risky(RiskClass::R5, PolicyLevel::L5Owner));
    assert!(is_deny(&v), "R5 — unconditional Deny: {v:?}");
}

#[test]
fn personal_data_to_third_party_is_deny_even_at_r0_l5() {
    let v = decide(&routed(DataClass::Personal, RetentionClass::ThirdParty));
    assert!(
        is_deny(&v),
        "Personal does not go into another retention: {v:?}"
    );
}

#[test]
fn public_data_to_third_party_is_not_denied_by_data() {
    let v = decide(&routed(DataClass::Public, RetentionClass::ThirdParty));
    assert!(!is_deny(&v), "Public allows external execution: {v:?}");
}

/// Assembles the write request from the actual bytes of the content: digest is considered.
/// Here, but not taken from the model text. `content`It doesn't take from the model text.
fn write_call(path: &str, content: &[u8]) -> RequestedCall {
    let digest = ContentDigest::of(content);
    RequestedCall::new("write", Some(path.to_owned()), content.to_vec(), &digest)
        .expect("digest is calculated using the same bytes:")
}

#[test]
fn same_tool_path_different_content_gets_different_decision() {
    // Given: one tool and one path, but different content.
    let first = write_call("notes/a.md", b"alpha");
    let second = write_call("notes/a.md", b"beta");
    assert_eq!(first.tool(), second.tool());
    assert_eq!(first.path(), second.path());
    assert_ne!(
        first.content_digest(),
        second.content_digest(),
        "Different content results in different digest:"
    );

    // When: the gate authorizes both calls with the same reason.
    let authorized_first = authorize_write(&first, "plan:1");
    let authorized_second = authorize_write(&second, "plan:1");

    // Then: the solutions don't match. If the solution had been accepted, it would have been. `(tool, path)`,
    // They would be equal, and the content replacement would pass under the same permission.
    assert_ne!(
        authorized_first, authorized_second,
        "One pair (tool, path) with different content results in different solutions:"
    );
    let (CallDecision::Authorized(first), CallDecision::Authorized(second)) =
        (&authorized_first, &authorized_second)
    else {
        panic!("Both calls with a correct digest must be Authorized: {authorized_first:?} / {authorized_second:?}");
    };
    assert_ne!(
        first.scope(),
        second.scope(),
        "Scope is linked to the digest, otherwise it does not distinguish the content:"
    );
    assert!(first.scope().contains(first.content_digest().as_hex()));
    assert!(second.scope().contains(second.content_digest().as_hex()));
}

#[test]
fn content_replaced_after_authorization_is_refused() {
    // Given: authorized call with content `alpha`.
    let digest = ContentDigest::of(b"alpha");
    let authorized = authorize_write(&write_call("notes/a.md", b"alpha"), "plan:1");
    let CallDecision::Authorized(authorized) = authorized else {
        panic!("A correct digest authorizes.");
    };

    // When: the content was replaced with `beta`.
    let replaced = authorized.verify_content(b"beta");

    // Then: the digest check rejects and calls both digests — the replacement does not pass.
    let error = replaced.expect_err("After authorization, the replacement must be a refusal.");
    assert!(error.to_string().contains(digest.as_hex()));
}

#[test]
fn a_claim_that_disagrees_with_the_bytes_is_refused() {
    // Given: the digest from `alpha`, and bytes — `beta` (This is how the content before the gate's decision looks.)
    // When: these bytes are collected as a request.
    let claimed = ContentDigest::of(b"alpha");

    // Then: the request is not collected — the digest is considered by bytes, not accepted on words.
    let built = RequestedCall::new(
        "write",
        Some("notes/a.md".to_owned()),
        b"beta".to_vec(),
        &claimed,
    );

    // They would be equal, and the content replacement would pass under the same permission.
    assert!(matches!(built, Err(RequestRefusal::DigestMismatch { .. })));
}

#[test]
fn content_digest_is_sha256_of_the_bytes() {
    // sha256("abc"End-to-end acceptance is independent of implementation.
    assert_eq!(
        ContentDigest::of(b"abc").as_hex(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}
