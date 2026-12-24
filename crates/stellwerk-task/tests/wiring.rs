//! M4-01: Gateway accessible from `stellwerk-task`.
//!
//! Before this dependency `decide()` lived in `stellwerk-gateway`, and `stellwerk-task`
//! did not depend on the gateway: zero occurrences in `Cargo.toml`The layer of permissions was
//! fully covered by tests and was unreachable from runtime — a "safe
//! gateway" next to a running worker and not affecting anything (F-10).
//!
//! The test is deliberately modest: it proves **importability and callability**
//! of the solution from the task, not that the runner calls it. The second is the
//! subject of M4-02/03, and until `runner.rs` is created (which is created by M2-09),
//! asserting the opposite would be checking nonexistent code.

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::gate::{decide, CallRequest, Verdict};
use stellwerk_gateway::permission::ToolRisk;

fn request(risk: ToolRisk, caller: PolicyLevel) -> CallRequest {
    CallRequest {
        tool: "write_note".to_string(),
        module: "notes".to_string(),
        risk,
        caller,
        data: DataClass::Public,
        model: ModelBinding {
            id: "b".to_string(),
            provider: "neuraldeep".to_string(),
            model_id: "m".to_string(),
            data_class: DataClass::Public,
            retention: RetentionClass::FirstParty,
            context_window: 200_000,
            max_output: 8_000,
            budget_tokens_per_task: 43_000,
        },
        interactive: true,
    }
}

#[test]
fn gateway_decide_is_callable_from_task_crate() {
    let verdict = decide(&request(
        ToolRisk::Classified(RiskClass::R2),
        PolicyLevel::L3Maintainer,
    ));
    assert_eq!(verdict, Verdict::Ask);
}

#[test]
fn gateway_denies_irreversible_risk_from_task_crate() {
    // R5 is assured at any level, including L5Owner: if a runner could reach it,
    // irreversible destruction would be delegated to the agent.
    let verdict = decide(&request(
        ToolRisk::Classified(RiskClass::R5),
        PolicyLevel::L5Owner,
    ));
    assert!(
        matches!(verdict, Verdict::Deny { .. }),
        "R5 should be Deny, received {verdict:?}"
    );
}

#[test]
fn gateway_denies_unclassified_tool_from_task_crate() {
    // Absence of data does not turn into a permission: an unknown tool
    // does not pass and the worker knows about it before anything is started.
    let verdict = decide(&request(ToolRisk::Unclassified, PolicyLevel::L0Local));
    assert!(
        matches!(verdict, Verdict::Deny { .. }),
        "Unclassified should be Deny, received {verdict:?}"
    );
}
