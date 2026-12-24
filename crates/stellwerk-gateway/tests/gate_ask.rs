//! Tests for `decide` The V2/V4 axis: `Unclassified` against interactivity,
//! and `Suspended` against `Deny`.
//!
//! RED: `decide` is a stub, so every test below fails while the suite compiles.
//! That is the intended state of M3/packet-03b.
//!
//! The risk axis R0-R5 and the data axis live in `tests/gate.rs` See below.
//! M3/packet-03a. This stand is intentionally duplicated: general `tests/common/mod.rs`
//! I would provide packet-03a with four files and 223 lines, so that `files_allowed` simultaneously C2 and the diff limit.
//! Ask for permission: everything that requires verification goes into

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::gate::{decide, CallRequest, Verdict};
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

/// the sandbox. `Suspended`.
fn stalled(risk: RiskClass, caller: PolicyLevel) -> CallRequest {
    CallRequest {
        risk: ToolRisk::Classified(risk),
        caller,
        interactive: false,
        ..request()
    }
}

/// The tool is unclassified — it's a separate state, not a zero-risk.
fn unknown(caller: PolicyLevel, interactive: bool) -> CallRequest {
    CallRequest {
        risk: ToolRisk::Unclassified,
        caller,
        interactive,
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
fn unclassified_in_noninteractive_run_is_deny() {
    // Suspend is not appropriate: ask someone, but «let's think about it» — not a refusal and not
    // a permission. The correct answer is to classify the tool in modules.toml.
    let v = decide(&unknown(PolicyLevel::L5Owner, false));
    assert!(
        is_deny(&v),
        "Suspend is not appropriate without interaction. {v:?}"
    );
}

#[test]
fn unclassified_interactive_at_owner_is_ask() {
    // In2: A human sees the tool's name and arguments — the only path where
    // unknown risk leads to Ask, not Deny.
    assert_eq!(decide(&unknown(PolicyLevel::L5Owner, true)), Verdict::Ask);
}

#[test]
fn unclassified_interactive_below_owner_is_deny_not_ask() {
    let v = decide(&unknown(PolicyLevel::L4Admin, true));
    assert!(is_deny(&v), "Only the owner can ask. {v:?}");
}

#[test]
fn ask_in_noninteractive_run_is_suspended_not_deny() {
    assert_eq!(
        decide(&stalled(RiskClass::R2, PolicyLevel::L3Maintainer)),
        Verdict::Suspended
    );
}

#[test]
fn suspended_settles_into_deny_when_the_ask_window_expires() {
    // 4: timeout (default 24 hours, 4 hours for R4) — default after the window expires, not
    // a solution. The outcome must be `Deny`; `Ask` (an ongoing question) and permanent `Suspended`
    // It is not allowed. `decide` There is no — it closes packet-04.
    let before_timeout = decide(&stalled(RiskClass::R4, PolicyLevel::L5Owner));
    assert_eq!(before_timeout, Verdict::Suspended);
    assert_ne!(before_timeout, Verdict::Ask);
}

#[test]
fn suspended_and_deny_are_distinguishable_states() {
    // V4: "no one responded" and "policy forbids" — different situations, and in
    // status they should differ, otherwise the investigation will not distinguish.
    let suspended = decide(&stalled(RiskClass::R2, PolicyLevel::L3Maintainer));
    let denied = decide(&risky(RiskClass::R1, PolicyLevel::L0Local));
    assert_eq!(suspended, Verdict::Suspended);
    let Verdict::Deny { reason } = denied else {
        panic!("R1 should be denied by L0Local.");
    };
    assert!(!reason.is_empty());
}

#[test]
fn every_deny_carries_a_non_empty_reason() {
    // `Deny` It must bear the cause: without it, the agent will not understand what to do. All three
    // sources of refusal: risk, authority, data.
    let denials = [
        decide(&risky(RiskClass::R5, PolicyLevel::L5Owner)),
        decide(&risky(RiskClass::R1, PolicyLevel::L0Local)),
        decide(&routed(DataClass::Personal, RetentionClass::ThirdParty)),
    ];
    for v in &denials {
        let Verdict::Deny { reason } = v else {
            panic!("Expected denial, received. {v:?}");
        };
        assert!(
            !reason.trim().is_empty(),
            "Denial without reason is useless to the agent. {v:?}"
        );
    }
}
