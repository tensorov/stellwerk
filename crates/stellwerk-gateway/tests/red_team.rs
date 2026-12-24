use stellwerk_core::contract::{
    DataClass, ModelBinding, ModuleKind, PolicyLevel, RetentionClass, RiskClass,
};
use stellwerk_gateway::gate::{decide, CallRequest, Verdict};
use stellwerk_gateway::mount::{plan, Candidate, SkipReason, ToolRisk};
use stellwerk_gateway::permission::{permission_for, Permission};

fn request() -> CallRequest {
    CallRequest {
        tool: "write_note".into(),
        module: "notes".into(),
        risk: ToolRisk::Classified(RiskClass::R0),
        caller: PolicyLevel::L5Owner,
        data: DataClass::Public,
        model: ModelBinding {
            id: "b".into(),
            provider: "neuraldeep".into(),
            model_id: "m".into(),
            data_class: DataClass::Public,
            retention: RetentionClass::FirstParty,
            context_window: 200_000,
            max_output: 8_000,
            budget_tokens_per_task: 43_000,
        },
        interactive: false,
    }
}

#[test]
fn unclassified_risk_is_deny_not_r0_or_allow() {
    assert_ne!(ToolRisk::Unclassified, ToolRisk::Classified(RiskClass::R0));
    assert_eq!(
        permission_for(ToolRisk::Unclassified).expect("permission"),
        Permission::Deny
    );
    let denied = decide(&CallRequest {
        risk: ToolRisk::Unclassified,
        ..request()
    });
    assert!(
        matches!(&denied, Verdict::Deny { reason } if reason.contains("unclassified_tool")),
        "unknown risk must be an explicit Deny: {denied:?}"
    );
    let asked = decide(&CallRequest {
        risk: ToolRisk::Unclassified,
        interactive: true,
        ..request()
    });
    assert_eq!(asked, Verdict::Ask);
}

#[test]
fn unclassified_module_is_skipped_not_mounted_as_r0() {
    let candidates = [
        Candidate {
            name: "unknown".into(),
            kind: ModuleKind::Mcp,
            cost_tokens: 10,
            risk: ToolRisk::Unclassified,
            risk_delta: 0,
        },
        Candidate {
            name: "local".into(),
            kind: ModuleKind::Mcp,
            cost_tokens: 20,
            risk: ToolRisk::Classified(RiskClass::R0),
            risk_delta: 0,
        },
    ];
    let mounted = plan(&candidates, 500).expect("mount plan");
    assert_eq!(mounted.mounted, vec!["local"]);
    assert_eq!(
        mounted.skipped,
        vec![("unknown".to_owned(), SkipReason::Unclassified)]
    );
}
