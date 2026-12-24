//! RED M4/packet-02: The runner MUST ask for permission on every tool invocation,
//! and the effective risk is taken from the DELEGATED registry, not from self-declaration `call.risk`.
//!
//! This checks the refusal. `decide` — it is closed in: `stellwerk-gateway`
//! (`tests/gate.rs`, `tests/gate_ask.rs`), — the achievement of the gate from the path of the runner.
//! The classes R0..R5 come from the test registry. `TestRegistry`The expected verdict is
//! From the very beginning `decide` According to that `CallRequest`, which `authorize` is obliged to collect from
//! the risk register used for testing should not have its own copy of the rules, otherwise
//! the test would check itself.
//!
//! Assertions — in variant (`matches!`/`assert_eq` on specific variant), not flag:
//! `Unclassified` must be DISTINCT from `R0` (Rule 6), and "no one responded" —
//! from "policy forbids" (Rule 4).

use std::cell::Cell;
use std::future::{ready, Future};
use std::path::Path;
use std::pin::Pin;

use stellwerk_core::contract::{
    DataClass, Event, EventRisk, ModelBinding, PolicyLevel, RetentionClass, RiskClass,
};
use stellwerk_gateway::gate::{decide, CallRequest};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::orchestrator::StaticRegistry;
use stellwerk_task::runner::{
    authorize, run_once, Call, CallAttempt, CallVerdict, ExecOutcome, RiskRegistry, Worker,
    WorkerError,
};

/// Each risk, including the absence of classification: matrix without `Unclassified` , therefore it is.
/// checks the law 6, without `R5` — that the policy itself denies.
const RISKS: [ToolRisk; 7] = [
    ToolRisk::Unclassified,
    ToolRisk::Classified(RiskClass::R0),
    ToolRisk::Classified(RiskClass::R1),
    ToolRisk::Classified(RiskClass::R2),
    ToolRisk::Classified(RiskClass::R3),
    ToolRisk::Classified(RiskClass::R4),
    ToolRisk::Classified(RiskClass::R5),
];

const LEVELS: [PolicyLevel; 6] = [
    PolicyLevel::L0Local,
    PolicyLevel::L1SharedRead,
    PolicyLevel::L2Contributor,
    PolicyLevel::L3Maintainer,
    PolicyLevel::L4Admin,
    PolicyLevel::L5Owner,
];

/// Risk assessment registry: The risk assessment of the tool class sets only it.
/// Tool outside the registry is `Err`, not `R0` default: unknown must be a refusal.
struct TestRegistry {
    entries: Vec<(String, String, ToolRisk)>,
}

impl TestRegistry {
    fn new() -> Self {
        Self {
            entries: vec![
                ("r0".into(), "m".into(), ToolRisk::Classified(RiskClass::R0)),
                ("r1".into(), "m".into(), ToolRisk::Classified(RiskClass::R1)),
                ("r2".into(), "m".into(), ToolRisk::Classified(RiskClass::R2)),
                ("r3".into(), "m".into(), ToolRisk::Classified(RiskClass::R3)),
                ("r4".into(), "m".into(), ToolRisk::Classified(RiskClass::R4)),
                ("r5".into(), "m".into(), ToolRisk::Classified(RiskClass::R5)),
                ("unclass".into(), "m".into(), ToolRisk::Unclassified),
            ],
        }
    }
}

impl RiskRegistry for TestRegistry {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
        self.entries
            .iter()
            .find(|(t, m, _)| t == tool && m == module)
            .map(|(_, _, risk)| *risk)
            .ok_or(PermissionError::TableIncomplete {
                risk: RiskClass::R0,
            })
    }
}

fn test_registry() -> TestRegistry {
    TestRegistry::new()
}

/// The tool whose class in the test registry is equal to the passed risk.
fn tool_for(risk: ToolRisk) -> (&'static str, &'static str) {
    match risk {
        ToolRisk::Unclassified => ("unclass", "m"),
        ToolRisk::Classified(RiskClass::R0) => ("r0", "m"),
        ToolRisk::Classified(RiskClass::R1) => ("r1", "m"),
        ToolRisk::Classified(RiskClass::R2) => ("r2", "m"),
        ToolRisk::Classified(RiskClass::R3) => ("r3", "m"),
        ToolRisk::Classified(RiskClass::R4) => ("r4", "m"),
        ToolRisk::Classified(RiskClass::R5) => ("r5", "m"),
    }
}

/// Binding, accepts any data type: the data axis checks the gate test, and
/// this would mask the risk-based refusal.
fn holds_any_data() -> ModelBinding {
    ModelBinding {
        id: "b".into(),
        provider: "neuraldeep".into(),
        model_id: "m".into(),
        data_class: DataClass::Personal,
        retention: RetentionClass::FirstParty,
        context_window: 200_000,
        max_output: 8_000,
        budget_tokens_per_task: 43_000,
    }
}

/// The call with a tool from the registry, but with UNNECESSARY self-declaration:
/// The decision must follow the registry, not `risk`.
fn call_for(risk: ToolRisk, interactive: bool) -> Call {
    let (tool, module) = tool_for(risk);
    Call {
        tool: tool.into(),
        module: module.into(),
        risk: ToolRisk::Unclassified,
        data: DataClass::Public,
        model: holds_any_data(),
        interactive,
    }
}

/// The same eye test through the gate — the request is prepared from the risk register,
/// not from `call.risk`. This is exactly what must be done, `authorize`.
fn as_request_applied(call: &Call, caller: PolicyLevel, reg: &dyn RiskRegistry) -> CallRequest {
    let applied = reg
        .risk_of(&call.tool, &call.module)
        .unwrap_or(ToolRisk::Unclassified);
    CallRequest {
        tool: call.tool.clone(),
        module: call.module.clone(),
        risk: applied,
        caller,
        data: call.data,
        model: call.model.clone(),
        interactive: call.interactive,
    }
}

/// One request — one solution: every scenario reads as "entry → verdict".
fn authorize_call(risk: ToolRisk, interactive: bool, caller: PolicyLevel) -> CallVerdict {
    authorize(&call_for(risk, interactive), caller, &test_registry()).verdict
}

/// Reason for refusal. The variant must be `Deny`An empty line would not inform the agent.
/// What to do, and the refusal would become indistinguishable from silence (F-22: call without trace).
fn denial_reason(verdict: &CallVerdict) -> &str {
    match verdict {
        CallVerdict::Deny { reason } => reason,
        other => panic!("Not Deny, but {other:?}The reason cannot be taken from nothing."),
    }
}

#[test]
fn a_tool_absent_from_the_registry_is_refused_even_when_the_caller_declares_r0() {
    let reg = test_registry();
    let mut c = call_for(ToolRisk::Classified(RiskClass::R0), false);
    // An instrument outside the registry, but the invoking declares R0 — this was done by the CLI path N1.
    c.tool = "bash".into();
    c.module = "fs".into();
    c.risk = ToolRisk::Classified(RiskClass::R0);
    let decision = authorize(&c, PolicyLevel::L5Owner, &reg);
    assert!(
        matches!(decision.verdict, CallVerdict::Deny { .. }),
        "The registry does not know. `bash`/`fs`But the declared R0 does not save: {:?}",
        decision.verdict
    );
    assert_ne!(
        decision.verdict,
        CallVerdict::Allow,
        "Self-declaration R0 does not authorize an unregistered tool."
    );
}

#[test]
fn changing_only_the_declared_risk_does_not_change_the_decision() {
    let reg = test_registry();
    let mut declared_r0 = call_for(ToolRisk::Classified(RiskClass::R4), true);
    declared_r0.risk = ToolRisk::Classified(RiskClass::R0);
    let mut declared_r5 = call_for(ToolRisk::Classified(RiskClass::R4), true);
    declared_r5.risk = ToolRisk::Classified(RiskClass::R5);

    let a = authorize(&declared_r0, PolicyLevel::L5Owner, &reg).verdict;
    let b = authorize(&declared_r5, PolicyLevel::L5Owner, &reg).verdict;
    assert_eq!(
        a, b,
        "Changing self-declaration does not change the decision."
    );
    assert_eq!(
        a,
        CallVerdict::Ask,
        "The decision is based on the registry R4, not on the declared R0/R5."
    );
}

#[test]
fn unclassified_tool_is_denied_even_for_the_owner() {
    let v = authorize_call(ToolRisk::Unclassified, false, PolicyLevel::L5Owner);
    assert!(matches!(v, CallVerdict::Deny { .. }), "Who to ask? {v:?}");
    assert_ne!(v, CallVerdict::Allow, "An unknown tool is not a zero risk.");
    assert_ne!(
        v,
        CallVerdict::Ask,
        "A question without interaction is not asked."
    );
}

#[test]
fn unclassified_tool_is_denied_below_the_policy_owner_even_interactively() {
    let v = authorize_call(ToolRisk::Unclassified, true, PolicyLevel::L3Maintainer);
    let why = "The owner of the policy can classify the tool.";
    assert!(matches!(v, CallVerdict::Deny { .. }), "{why}: {v:?}");
    assert_ne!(
        v,
        CallVerdict::Ask,
        "Do not ask for what is not wanted - even refusal is not issued."
    );
}

#[test]
fn r5_is_denied_even_for_the_owner_and_even_interactively() {
    let v = authorize_call(
        ToolRisk::Classified(RiskClass::R5),
        true,
        PolicyLevel::L5Owner,
    );
    let why = "The irreversible destruction is not delegated to the agent at any level.";
    assert!(matches!(v, CallVerdict::Deny { .. }), "{why}: {v:?}");
    assert_ne!(v, CallVerdict::Ask, "R5 is not asked: force-push by hand.");
}

#[test]
fn r2_below_the_contract_level_is_denied_before_any_question() {
    let v = authorize_call(
        ToolRisk::Classified(RiskClass::R2),
        true,
        PolicyLevel::L2Contributor,
    );
    assert!(
        matches!(v, CallVerdict::Deny { .. }),
        "Below the required level: {v:?}"
    );
    assert_ne!(v, CallVerdict::Ask, "Lack of level denies until Ask.");
}

#[test]
fn r2_at_the_contract_level_asks_when_someone_can_answer() {
    let v = authorize_call(
        ToolRisk::Classified(RiskClass::R2),
        true,
        PolicyLevel::L3Maintainer,
    );
    assert_eq!(
        v,
        CallVerdict::Ask,
        "There is someone to ask, and the question is asked."
    );
}

#[test]
fn r0_at_a_contributor_is_allowed() {
    let v = authorize_call(
        ToolRisk::Classified(RiskClass::R0),
        true,
        PolicyLevel::L2Contributor,
    );
    assert_eq!(
        v,
        CallVerdict::Allow,
        "It is forbidden to do everything, otherwise pessimism is proven."
    );
}

#[test]
fn unclassified_and_r0_are_two_states_and_not_one_verdict() {
    let at = PolicyLevel::L2Contributor;
    let unknown = authorize_call(ToolRisk::Unclassified, true, at);
    let read_only = authorize_call(ToolRisk::Classified(RiskClass::R0), true, at);
    assert_ne!(
        unknown, read_only,
        "When at one level, the tool and reading coincide - Law 6."
    );
    assert!(
        matches!(unknown, CallVerdict::Deny { .. }),
        "Without data → refusal: {unknown:?}"
    );
    assert_eq!(read_only, CallVerdict::Allow, "Known reading is allowed.");
}

#[test]
fn no_answer_is_suspended_and_not_a_policy_refusal() {
    let v = authorize_call(
        ToolRisk::Classified(RiskClass::R2),
        false,
        PolicyLevel::L3Maintainer,
    );
    assert_eq!(
        v,
        CallVerdict::Suspended,
        "Ask for help is not a refusal (V4)"
    );
    assert_ne!(
        v,
        CallVerdict::Ask,
        "A question without interaction is not asked."
    );
}

#[test]
fn a_refusal_names_its_reason_so_the_refusal_can_be_recorded() {
    let unknown = authorize_call(ToolRisk::Unclassified, false, PolicyLevel::L5Owner);
    let r5 = authorize_call(
        ToolRisk::Classified(RiskClass::R5),
        true,
        PolicyLevel::L5Owner,
    );
    for (what, verdict) in [("Unclassified", unknown), ("R5", r5)] {
        let why =
            "Refusal without reason cannot be recorded, and it is indistinguishable from silence";
        assert!(!denial_reason(&verdict).trim().is_empty(), "{what}: {why}");
    }
}

/// The main package test: there is no path returning the verdict around it. `authorize` There is no path returning the verdict around it.
/// `decide`F-10 did not grow because "we forgot to call", but because a direct call was possible, but no one did it; equality gate is equal to the matrix of inputs.
/// The gate is equal to the matrix of inputs.
/// The class closes, not the current instance. Classes are taken from the registry, so
/// The matrix does not depend on self-declaration.
#[test]
fn every_verdict_is_the_gate_verdict_so_allow_has_no_second_source() {
    let reg = test_registry();
    let (mut allowed, mut denied) = (0usize, 0usize);
    for risk in RISKS {
        for caller in LEVELS {
            for interactive in [false, true] {
                let call = call_for(risk, interactive);
                let got = authorize(&call, caller, &reg).verdict;
                let want = decide(&as_request_applied(&call, caller, &reg));
                let why = "Runner cannot resolve differently than gate";
                assert_eq!(
                    got, want,
                    "{why}: {risk:?} The question was asked. {caller:?}, interactive{interactive}"
                );
                match got {
                    CallVerdict::Allow => allowed += 1,
                    CallVerdict::Deny { .. } => denied += 1,
                    _ => {}
                }
            }
        }
    }
    assert!(allowed > 0, "Matrix without Allow proves only pessimism");
    assert!(denied > 0, "Matrix without Deny proves only optimism");
}

// ═══════════════════════════════════════════════════════════════════════════
// N1/F8 — the receipt bears the risk registered in the registry, and both registry's refusal does not start.
// ═══════════════════════════════════════════════════════════════════════════
//
// Tests verify the `authorize` solution in isolation. Here, it checks that it
// reaches the observed result: the recorded receipt and the fact of running. The receipt is
// the `GateDecision.risk` placed in the stream; if it were taken from `call.risk`, self-declaration
// would again become the source of truth, only one step later.

type Exec<'a> = Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + 'a>>;

/// Worker for checking receipts and refusals. The trusted registry: the tool class is passed, not from it.
/// from it, not from `call.risk`The counter is separate from the record, otherwise "worker would have run without a runner."
/// The check must carry the risk registered, not the declaration of the call.
struct RecordingWorker {
    launches: Cell<usize>,
    registry: Box<dyn RiskRegistry>,
}

impl RecordingWorker {
    fn new(registry: impl RiskRegistry + 'static) -> Self {
        Self {
            launches: Cell::new(0),
            registry: Box::new(registry),
        }
    }
}

impl Worker for RecordingWorker {
    fn exec(&self, _workspace_ref: &str, call: &Call) -> Exec<'_> {
        self.launches.set(self.launches.get() + 1);
        Box::pin(ready(Ok(ExecOutcome {
            output: format!("Output {}", call.tool),
        })))
    }

    fn spawned(&self) -> usize {
        self.launches.get()
    }

    fn registry(&self) -> &dyn RiskRegistry {
        self.registry.as_ref()
    }
}

fn store() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).expect("Open.")
}

async fn receipts(store: &SqliteStore, task: &str) -> Vec<Event> {
    store
        .list_by_task(task)
        .await
        .expect("Sampling.")
        .into_iter()
        .filter(|event| event.event_type == "run.call")
        .collect()
}

/// N1/F8: The check must carry the risk registered, not the declaration of the call.
/// Classes are intentionally DIFFERENT: `call.risk` R0 declares, R4 registers. The test passes only when they match, and it would be blind without evidence.
/// It would not prove anything — it would be blind without evidence.
/// For the defect for which it was written.
#[tokio::test]
async fn the_receipt_carries_the_applied_registry_risk_not_the_declared_one() {
    let store = store();
    let declared = ToolRisk::Classified(RiskClass::R0);
    let applied = ToolRisk::Classified(RiskClass::R4);
    assert_ne!(
        declared, applied,
        "Classes must differ, otherwise the test is blind"
    );

    // Tool `r4`/`m` There is an entry in the registry as R4; the invoking declares R0 and waits for
    // a human response (L5Owner + interactive -> Ask, not execution).
    let worker = RecordingWorker::new(test_registry());
    let mut call = call_for(ToolRisk::Classified(RiskClass::R4), true);
    call.risk = declared;
    let attempt = CallAttempt {
        task_id: "t-receipt".into(),
        call,
        caller: PolicyLevel::L5Owner,
        workspace_ref: "ws-n1".into(),
    };

    let got = run_once(&attempt, &worker, &store).await.expect("Question");
    assert_eq!(got, CallVerdict::Ask, "R4 for the owner is interactive");
    assert_eq!(
        worker.spawned(),
        0,
        "Worker does not start: check count is not one"
    );

    let seen = receipts(&store, "t-receipt").await;
    assert_eq!(seen.len(), 1, "Exactly one check: check count is not one");
    let receipt = &seen[0];
    assert_eq!(
        receipt.risk,
        EventRisk::Classified(RiskClass::R4),
        "Check column: R4 registered"
    );
    assert_ne!(
        receipt.risk,
        EventRisk::Classified(RiskClass::R0),
        "Check declared by caller: not in check"
    );
    assert_eq!(
        receipt.payload.get("risk").map(String::as_str),
        Some("R4"),
        "Check payload: class applied, not self-declaration"
    );
}

/// The registry without an instrument returns `Ok(Unclassified)` — exactly as
/// production `StaticRegistry` does for an absent tool. Unknown resolves policy:
/// interactive owner — QUESTION (human gate), others — refusal. In both cases,
/// worker does not start: `Ask` — not `Allow`. Asserting “unknown always Deny” would be
/// untrue: the interactive owner gets exactly `Ask`.
#[tokio::test]
async fn an_unclassified_registry_answer_never_executes_and_asks_only_the_owner() {
    let store = store();
    // An empty production registry: any tool -> Ok(Unclassified).
    let registry = StaticRegistry(&[]);
    let mut saw_ask = false;
    let mut saw_deny = false;

    let cases: [(bool, PolicyLevel, &str); 3] = [
        (true, PolicyLevel::L5Owner, "Interactive owner"),
        (
            false,
            PolicyLevel::L5Owner,
            "Owner without response channel",
        ),
        (true, PolicyLevel::L3Maintainer, "Lower than owner"),
    ];
    for (interactive, caller, what) in cases {
        let worker = RecordingWorker::new(registry);
        let mut call = call_for(ToolRisk::Unclassified, interactive);
        call.tool = "absent-tool".into();
        call.module = "absent-module".into();
        let attempt = CallAttempt {
            task_id: "t-unclass".into(),
            call,
            caller,
            workspace_ref: "ws-n1".into(),
        };
        let got = run_once(&attempt, &worker, &store)
            .await
            .expect("run_once ok");
        assert_eq!(worker.spawned(), 0, "{what}Not fulfillment");
        match (interactive && caller == PolicyLevel::L5Owner, got) {
            (true, CallVerdict::Ask) => saw_ask = true,
            (false, CallVerdict::Deny { .. }) => saw_deny = true,
            (_, other) => panic!("{what}Incorrect verdict {other:?}"),
        }
    }
    assert!(saw_ask, "The interactive owner must get Deny, not Ask.");
    assert!(saw_deny, "Others must get Deny.");
}

/// Error in the registry – a second rejection path, different from `Ok(Unclassified)`: lookup not
/// Can answer, and `authorize` Rejects until execution. Checked separately, otherwise
/// Two different rejections would merge into one and "no data" would become indistinguishable from "registry"
/// Broken (Article 6)
struct RefusingRegistry;

impl RiskRegistry for RefusingRegistry {
    fn risk_of(&self, _tool: &str, _module: &str) -> Result<ToolRisk, PermissionError> {
        Err(PermissionError::TableIncomplete {
            risk: RiskClass::R0,
        })
    }
}

#[tokio::test]
async fn a_registry_error_refuses_before_execution() {
    let store = store();
    let worker = RecordingWorker::new(RefusingRegistry);
    let attempt = CallAttempt {
        task_id: "t-registry-err".into(),
        call: call_for(ToolRisk::Classified(RiskClass::R0), true),
        caller: PolicyLevel::L5Owner,
        workspace_ref: "ws-n1".into(),
    };
    let got = run_once(&attempt, &worker, &store)
        .await
        .expect("run_once ok");
    match got {
        CallVerdict::Deny { reason } => assert!(
            reason.contains("registry_refused"),
            "The refusal must name the registry path, not the policy: {reason}"
        ),
        other => panic!("The error registry must give Deny, not: {other:?}"),
    }
    assert_eq!(worker.spawned(), 0, "The error registry must not execute.");
}
