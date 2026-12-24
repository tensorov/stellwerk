//! Session (M3-11a RED) contract: States, not scenarios of calls — routing in 11b,
//! Questions and failures in 11c, implementation in 12. The module takes the public API, not `#[path]`:
//! the one who would have put up a second copy and left the export unvetted (F-14).

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Mutex;

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::gate::{CallRequest, Verdict};
use stellwerk_gateway::mount::MountPlan;
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_gateway::receipt::Receipt;
use stellwerk_gateway::session::{
    drive, ApprovalRequest, CallOutcome, Session, SessionError, ToolBackend, ToolError,
};

/// Session donor: fields of the test are not checked, they are filled in reasonably.
fn session() -> Session {
    Session {
        id: "run-11a".into(),
        plan: MountPlan {
            mounted: vec!["read_file".into()],
            skipped: Vec::new(),
        },
        caller: PolicyLevel::L5Owner,
        budget_tokens: 43_000,
        token_calibration: None,
        calls: 0,
        subagent_depth: 0,
        root: std::env::temp_dir().join("m3-11a"),
    }
}

/// Request donor: deals with 11b and 11c, here only the entry point is needed.
fn request() -> CallRequest {
    CallRequest {
        tool: "read_file".into(),
        module: "reg".into(),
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

/// The seam repair: it counts calls and returns a pre-set answer. It is required to —
/// "the tool was not called" is not proven if it is not seen that it was not called.
struct Fake {
    /// Who passed the call: empty — never called anyone.
    invoked: Mutex<Vec<String>>,
    /// Tool's answer: `Err` — fell.
    reply: Result<String, ToolError>,
}

impl ToolBackend for Fake {
    /// Mark the call and send the pre-defined receipt.
    fn invoke(
        &self,
        tool: &str,
        _input: &str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ToolError>> + Send + '_>> {
        let invoked = &self.invoked;
        let (tool, reply) = (tool.to_owned(), self.reply.clone());
        Box::pin(async move {
            invoked
                .lock()
                .expect("The mutex is already initialized.")
                .push(tool);
            reply
        })
    }
}

#[test]
fn a_failed_tool_keeps_its_receipt_inside_the_error() {
    // Given: The tool fell and the call receipt is recorded. Then: The receipt is available after the error.
    // When `Result<CallOutcome, _>` it would otherwise vanish, the call without a trace would be indistinguishable from
    // a call that never existed.
    let err = SessionError::Tool {
        source: ToolError("A client's failure".into()),
        receipt: Box::new(Receipt {
            call_id: "call-1".into(),
            tool: "read_file".into(),
            module: "reg".into(),
            verdict: Verdict::Allow,
            risk: RiskClass::R0,
            empty_input_digest: "a".repeat(64),
            full_output_hash: "b".repeat(64),
            truncated: false,
            duration_ms: 3,
            ts: "2026-09-29T00:00:00Z".into(),
        }),
    };
    match err {
        SessionError::Tool { source, receipt } => {
            let want = ToolError("A client's failure".into());
            assert_eq!(source, want, "A client's text is correct");
            assert_eq!(receipt.call_id, "call-1", "A check arrived");
            assert_eq!(receipt.empty_input_digest.len(), 64, "A check is filled");
        }
        other => panic!("Expected SessionError::Tool, received {other:?}"),
    }
}

#[test]
fn an_expired_question_is_not_a_policy_denial() {
    // Given: expired question and policy denial. Then: it is a different state — different
    // variations and different paths. The refusal comes to `Ok`, expiration to `Err`: to
    // merge them would be to call it a refusal that was not denied (V4).
    let timeout = SessionError::ApprovalTimeout;
    let denied = Verdict::Deny {
        reason: "risk_denied: R5".into(),
    };
    assert!(
        matches!(&timeout, SessionError::ApprovalTimeout),
        "own variant"
    );
    assert_ne!(
        format!("{timeout:?}"),
        format!("{denied:?}"),
        "evidence is different"
    );
    let refused: Result<CallOutcome, SessionError> = Ok(CallOutcome {
        verdict: denied,
        shaped: None,
        receipt: None,
    });
    assert!(refused.is_ok(), "session denial policy");
}

#[test]
fn the_question_survives_the_inbox_round_trip() {
    // Given: how it will land in inbox. Then: read back without distortion, and
    // `empty_args_digest` remains sha256 — confirms the same arguments that were seen.
    let asked = ApprovalRequest {
        run_id: "run-11a".into(),
        tool: "read_file".into(),
        risk: ToolRisk::Classified(RiskClass::R2),
        empty_args_digest: "ab".repeat(32),
        requested_at: "2026-09-29T00:00:00Z".into(),
        expires_at: "2026-09-29T04:00:00Z".into(),
    };
    let wire = serde_json::to_value(&asked).expect("question serializable");
    let back: ApprovalRequest = serde_json::from_value(wire.clone()).expect("reads");
    assert_eq!(back, asked, "question not distorted");
    assert_eq!(
        wire["empty_args_digest"], asked.empty_args_digest,
        "hash is correct"
    );
    assert_eq!(wire["risk"], "R2", "risk on wire — class word");
    // Unknown risk is experienced in its own state, not evolving into R0.
    let blind = ApprovalRequest {
        risk: ToolRisk::Unclassified,
        ..asked
    };
    let blind_wire = serde_json::to_value(&blind).expect("serializable");
    let back: ApprovalRequest = serde_json::from_value(blind_wire).expect("reads");
    assert_eq!(back.risk, ToolRisk::Unclassified, "unknown ≠ R0");
}

#[test]
fn a_new_session_keeps_no_subagents_and_has_where_to_ask() {
    // Given: new session. Then: the depth of sub-agents NABLUDAMA is 0 (V3) — otherwise
    // the rule won't be distinguishable from its absence after half a year. `root` answers to the question
    // "where is .stellwerk/inbox/<run_id>.json written", otherwise where to put the question.
    let s = session();
    assert_eq!(s.subagent_depth, 0, "The V3 holds the depth.");
    assert_eq!(s.calls, 0, "An invisible call is not considered.");
    let question: PathBuf = s.root.join(format!(".stellwerk/inbox/{}.json", s.id));
    assert!(
        question.starts_with(&s.root),
        "Question root of the session."
    );
}

#[test]
fn the_seam_is_reachable_and_the_test_drives_the_future_itself() {
    // Given: A seam cut in place of a live process — the gateway tools do not execute.
    // Then: `handle` ACCEPTS the cut and delivers a future that `drive` leads to
    // The task is performed by a third party: `kre8t`. `tokio` It is not dependent, but the survey is declared in `session.rs`
    // For 11b and 11c. What verdict will come — decides packet-12; here, the patch, not the behavior.
    // The behavior before packet-12 fails exactly on the bypass. `handle`.
    let mut s = session();
    let fake = Fake {
        invoked: Mutex::new(Vec::new()),
        reply: Ok("Output".into()),
    };
    let outcome = drive(s.handle(&request(), &fake));
    // The follow-up must be in any case: receipt — either in success or inside an error. Expired question does not require: the tool was not called, and it was not possible to call it.
    // The session creation is not a failure.
    let traced = match &outcome {
        Ok(outcome) => outcome.receipt.is_some(),
        Err(SessionError::Tool { receipt, .. }) => !receipt.call_id.is_empty(),
        Err(SessionError::Calibration { receipt, .. }) => !receipt.call_id.is_empty(),
        Err(SessionError::ApprovalTimeout) => true,
    };
    assert!(traced, "Call without trace: {outcome:?}");
}
