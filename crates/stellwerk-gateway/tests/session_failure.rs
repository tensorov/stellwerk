//! Question the operator, expiration of his, denial of sub-agents and instrument malfunction (M3-11c RED).
//! `handle` — bypass: four scenarios fall on it; routing — 11b, implementation — 12b.
//! Public API instead `#[path]` (F-14) and declared in `session.rs` `drive`: cannot write your own.

use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Mutex;

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::gate::{decide, CallRequest, Verdict};
use stellwerk_gateway::mount::MountPlan;
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_gateway::session::{
    drive, ApprovalRequest, Session, SessionError, TokenCalibration, ToolBackend, ToolError,
};

/// the only tool in the plan: everything that is not there, outside the installation.
const MOUNTED: &str = "read_file";

/// Welding seam: considers and remembers calls — "instrument did not call" otherwise not provable.
struct Fake {
    /// who was called, in order: empty — never called once.
    invoked: Mutex<Vec<String>>,
    /// Tool's answer: `Err` — fell.
    reply: Result<String, ToolError>,
}

impl Fake {
    fn new(reply: Result<String, ToolError>) -> Self {
        Self {
            invoked: Mutex::new(Vec::new()),
            reply,
        }
    }

    /// who was called, in order of calls.
    fn seen(&self) -> Vec<String> {
        self.invoked
            .lock()
            .expect("The mutex is already initialized.")
            .clone()
    }
}

impl ToolBackend for Fake {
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

/// Session root in the temporal directory: question must lie on disk, and key `tempfile` into a separate column, and
/// workspace does not exist `cargo add` Denied. `create_dir_all` The run is being retracted.
struct Workspace(PathBuf);

impl Workspace {
    /// Catalog for session; tags split catalogs for different scenarios.
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sw11c-{}-{tag}", std::process::id()));
        fs::create_dir_all(&dir).expect("The session is paused.");
        Self(dir)
    }

    /// Question path in inbox — declared layout in `Session::root`.
    fn question(&self, run_id: &str) -> PathBuf {
        self.0.join(format!(".stellwerk/inbox/{run_id}.json"))
    }
}

impl Drop for Workspace {
    /// Remove: scattered across `/tmp` questions indistinguishable from real.
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Session donor: one tool is mounted, the root is a temporary catalog for scenarios.
fn session(run_id: &str, root: &Path) -> Session {
    Session {
        id: run_id.into(),
        plan: MountPlan {
            mounted: vec![MOUNTED.into()],
            skipped: Vec::new(),
        },
        caller: PolicyLevel::L5Owner,
        budget_tokens: 43_000,
        token_calibration: None,
        calls: 0,
        subagent_depth: 0,
        root: root.to_path_buf(),
    }
}

/// Request donor: scenarios differ in risk, interactive is EXCLUDED — otherwise `decide` It would have been `Ask`.
fn request(risk: RiskClass) -> CallRequest {
    CallRequest {
        tool: MOUNTED.into(),
        module: "reg".into(),
        risk: ToolRisk::Classified(risk),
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
fn an_unanswered_ask_suspends_and_writes_the_question_to_the_inbox() {
    // Given: R2 asks for permission, but cannot be asked. Then: `Suspended` End-to-end acceptance and question in
    // inbox reads a file, not the returned value: presence and absence are indistinguishable.
    let ws = Workspace::new("suspend");
    let mut s = session("run-11c-suspend", &ws.0);
    let fake = Fake::new(Ok("Output".into()));
    let out = drive(s.handle(&request(RiskClass::R2), &fake)).expect("The pause is not a failure.");
    assert!(matches!(out.verdict, Verdict::Suspended), "No one can ask.");
    assert!(
        fake.seen().is_empty(),
        "No one was called: {:?}",
        fake.seen()
    );
    let raw = fs::read_to_string(ws.question(&s.id)).expect("The question fell into the inbox.");
    let back: ApprovalRequest = serde_json::from_str(&raw).expect("The question was broken down.");
    assert_eq!(back.run_id, s.id, "The run was in the question.");
    assert_eq!(
        back.empty_args_digest.len(),
        64,
        "sha256: {:?}",
        back.empty_args_digest
    );
    assert!(!back.expires_at.is_empty(), "The response time was set.");
}

#[test]
fn an_expired_question_is_not_a_policy_denial() {
    // Given: a question with a closed window. Then: `ApprovalTimeout`, but not `Deny` — "no one responded"
    // and "by policy" are different things (V4, law 6), and `is_err` they would be merged with refusal.
    let ws = Workspace::new("expired");
    let mut s = session("run-11c-expired", &ws.0);
    let file = ws.question(&s.id);
    fs::create_dir_all(file.parent().expect("Directory:")).expect("The inbox was created.");
    let asked = ApprovalRequest {
        run_id: s.id.clone(),
        tool: MOUNTED.into(),
        risk: ToolRisk::Classified(RiskClass::R2),
        empty_args_digest: "a".repeat(64),
        requested_at: "2020-01-01T00:00:00Z".into(),
        expires_at: "2020-01-01T04:00:00Z".into(),
    };
    let wire = serde_json::to_string(&asked).expect("question serializable");
    fs::write(&file, wire).expect("The question was recorded.");
    let fake = Fake::new(Ok("Output".into()));
    let req = request(RiskClass::R2);
    assert!(
        !matches!(decide(&req), Verdict::Deny { .. }),
        "The question was accepted."
    );
    let err = drive(s.handle(&req, &fake)).expect_err("The session expired — the session failed.");
    assert!(matches!(&err, SessionError::ApprovalTimeout), "{err:?}");
    assert!(err.to_string().contains("approval_timeout"), "{err}");
    assert!(
        fake.seen().is_empty(),
        "No one was called: {:?}",
        fake.seen()
    );
}

#[test]
fn r2_and_above_never_create_a_subagent() {
    // Given: risk R2 and above. Then: the depth of sub-agents is 0, and it checks the field, not the text
    // instruction: text-based prohibitions are ignored by the model (F1 caught post-hoc-detector), and
    // rule without observable state after half a year cannot be distinguished (V3).
    for risk in [RiskClass::R2, RiskClass::R3, RiskClass::R4] {
        let ws = Workspace::new(&format!("sub-{risk:?}"));
        let mut s = session(&format!("run-11c-{risk:?}"), &ws.0);
        let fake = Fake::new(Ok("Output".into()));
        drive(s.handle(&request(risk), &fake)).expect("The pause is not a failure.");
        assert_eq!(
            s.subagent_depth, 0,
            "The question was asked. {risk:?} The depth (V3) is being checked."
        );
        assert!(
            fake.seen().is_empty(),
            "The question was asked. {risk:?} did not call"
        );
    }
}

#[test]
fn a_failed_tool_carries_its_receipt_inside_the_error() {
    // Given: R0 is allowed, the tool is called and it falls. Then: `SessionError::Tool` with a receipt
    // Inside the error: otherwise, the receipt would disappear, and the call would be indistinguishable from non-existent. By
    // Variation, not `is_err`: the tool's failure cannot be distinguished from an expired window.
    let ws = Workspace::new("tool");
    let mut s = session("run-11c-tool", &ws.0);
    let fake = Fake::new(Err(ToolError("fell".into())));
    let err = drive(s.handle(&request(RiskClass::R0), &fake)).expect_err("tool fell");
    assert_eq!(fake.seen(), [MOUNTED.to_owned()], "hole once");
    match err {
        SessionError::Tool { source, receipt } => {
            assert_eq!(
                source,
                ToolError("fell".into()),
                "A client's text is correct"
            );
            assert_eq!(receipt.tool, MOUNTED, "receipt for this call");
            assert!(
                !receipt.call_id.is_empty(),
                "receipt without call_id cannot be found"
            );
            assert_eq!(
                receipt.empty_input_digest.len(),
                64,
                "empty body input digest, not empty string"
            );
        }
        other => panic!("Expected SessionError::Tool, received {other:?}"),
    }
}

/// Calibration-Donor: Pair "provider/model" as `request`, arbitrary value.
/// Measurement Qwen and four tools' AttestationGate not a system constant, substituting it
/// here would declare a cost per byte measured for one model; "token per byte" price
/// overstates, so it undercuts any real calibration.
fn calibration(tokens_per_byte: f64) -> TokenCalibration {
    TokenCalibration {
        provider: "neuraldeep".into(),
        model_id: "m".into(),
        tokens_per_byte,
        measured_at: "2026-09-29T00:00:00Z".into(),
        source: "test".into(),
    }
}

/// The refusal must state the reason and not claim to be two already announced: "tool
/// has fallen" and "no one answered the question" — about something else (V4, Law 6). The name of the future variant
/// is not mentioned: it is not yet there, and mentioning an nonexistent variant would not give the test
/// the sandbox — RED must compile, otherwise it would not say anything about truncation.
fn assert_calibration_refusal(err: &SessionError) {
    assert!(
        !matches!(err, SessionError::Tool { .. }),
        "tool responded: {err:?}"
    );
    assert!(
        !matches!(err, SessionError::ApprovalTimeout),
        "window of response is irrelevant: {err:?}"
    );
    let named = err.to_string().to_lowercase();
    assert!(
        named.contains("calibrat") || named.contains("tokens_per_byte"),
        "reason must be named, not silent: {named}"
    );
}

#[test]
fn a_calibrated_oversized_output_is_truncated_and_the_full_body_lands_in_an_artifact() {
    // Given: calibration of your own model and the output is obviously above the threshold. Then: `truncated` and in
    // receipt, and in shaping, the full body — in the artifact, and the hash is calculated based on the full body:
    // the hash of the truncated text would fail to verify the artifact against its own hash (REVIEW §3.3).
    let ws = Workspace::new("truncated");
    let mut s = session("run-12c-truncated", &ws.0);
    s.token_calibration = Some(calibration(1.0));
    let body = "Output".repeat(40_000);
    let fake = Fake::new(Ok(body.clone()));
    let out = drive(s.handle(&request(RiskClass::R0), &fake)).expect("The call succeeded.");
    let shaped = out.shaped.expect("The budget cut is addressed in 12c.");
    let receipt = out.receipt.expect("The receipt for a successful call.");
    assert!(
        shaped.truncated,
        "The output exceeds the threshold, but fits."
    );
    assert!(
        receipt.truncated,
        "The receipt must say about the cut: otherwise, the output disappears silently."
    );
    assert_eq!(
        shaped.sha256.len(),
        64,
        "The hash is defined for the cut: {shaped:?}"
    );
    let artifact = shaped
        .artifact_path
        .expect("The cut output without an artifact is silent.");
    assert_eq!(
        fs::read_to_string(&artifact).expect("The artifact is read."),
        body,
        "In the artifact, the full body is present, not the cut text."
    );
    assert!(
        shaped.text.starts_with("Output"),
        "The context has left the beginning of the output."
    );
    assert!(shaped.text.len() < body.len(), "End-to-end acceptance");
    // The artifact is named by this hash — verification would be by the eyes, and only the full body would give such
    // hash; the truncated text would give a different one, and the discrepancy would be detected during verification.
    let named = format!("{}.txt", shaped.sha256);
    assert_eq!(
        artifact.file_name().expect("Artifact name"),
        std::ffi::OsStr::new(&named),
        "Artifact hash of full body"
    );
    assert_eq!(
        receipt.full_output_hash, shaped.sha256,
        "Single hash of full body"
    );
}

#[test]
fn an_output_that_fits_carries_no_artifact_path() {
    // Given: calibration is present, but the body did not fit through the threshold. Then: `truncated = false` and
    // `artifact_path = None` — the path to a non-existent file would have been revealed by the end of the month, and
    // not earlier.
    let ws = Workspace::new("fits");
    let mut s = session("run-12c-fits", &ws.0);
    s.token_calibration = Some(calibration(1.0));
    let fake = Fake::new(Ok("Output".into()));
    let out = drive(s.handle(&request(RiskClass::R0), &fake)).expect("The call succeeded.");
    let shaped = out.shaped.expect("Always resolves, even when body fits");
    assert!(!shaped.truncated, "Short output fits threshold");
    assert!(
        shaped.artifact_path.is_none(),
        "Path to nonexistent file — silent failure: {:?}",
        shaped.artifact_path
    );
    assert_eq!(
        shaped.text, "Output",
        "Body goes into context without removal"
    );
}

#[test]
fn a_session_without_a_calibration_refuses_instead_of_pretending_output_is_free() {
    // Given: `token_calibration: None` — there is no measurement. Then: a clear refusal, not "output"
    // Nothing is worth it. `unwrap_or(0.0)` Would give «in» and a silent absence.
    // Cuts, that is, unknown, transformed into a permission (Law 6).
    let ws = Workspace::new("uncalibrated");
    let mut s = session("run-12c-uncalibrated", &ws.0);
    assert!(
        s.token_calibration.is_none(),
        "Donor without calibration — scenario input"
    );
    let fake = Fake::new(Ok("Output".repeat(40_000)));
    let err = drive(s.handle(&request(RiskClass::R0), &fake))
        .expect_err("No measurement — does not mean \"output is free\"");
    assert_calibration_refusal(&err);
}

#[test]
fn a_calibration_measured_on_another_model_is_refused_not_applied() {
    // Given: the same size, but measured by a different pair «provider/model». Then: refusal, not
    // Application: the cut by a different tokeniser looks plausible and incorrect.
    // distinguish it from itself by result.
    let ws = Workspace::new("foreign");
    let mut s = session("run-12c-foreign", &ws.0);
    let mut foreign = calibration(1.0);
    foreign.provider = "anthropic".into();
    foreign.model_id = "claude".into();
    s.token_calibration = Some(foreign);
    let fake = Fake::new(Ok("Output".repeat(40_000)));
    let err = drive(s.handle(&request(RiskClass::R0), &fake))
        .expect_err("End-to-end measurement of a third-party model is not our measurement.");
    assert_calibration_refusal(&err);
}

#[test]
fn an_unusable_tokens_per_byte_is_refused_instead_of_becoming_a_fitting_budget() {
    // Given: zero, negative, infinity or `NaN`. Then: refusal. Zero — it’s “no cost”, infinity — “cut everything”: both look like solutions with
    // a threshold that no one set, and
    // choosing. `shape()` distinguishes "not fit" and "no where to measure".
    // and "no where to measure".
    for bad in [0.0, -1.0, f64::INFINITY, f64::NAN] {
        let ws = Workspace::new(&format!("bad-{bad:?}"));
        let mut s = session(&format!("run-12c-bad-{bad:?}"), &ws.0);
        s.token_calibration = Some(calibration(bad));
        let fake = Fake::new(Ok("Output".repeat(40_000)));
        let err = drive(s.handle(&request(RiskClass::R0), &fake))
            .expect_err("The question was asked. {bad:?} There are no cuts — only refusal.");
        assert_calibration_refusal(&err);
    }
}
