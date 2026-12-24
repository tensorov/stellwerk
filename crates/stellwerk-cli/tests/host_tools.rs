//! a02: The gate applies only to the workspace `AuthorizedCall`.
//!
//! The gate grants a recording permission in a separate state: `GateDecision::Authorized`
//! It bears itself `AuthorizedCall`, and `Allow`/`Deny`/`Ask`/`Suspended`/`Unclassified`
//! Such values do not exist. Therefore, a bare permission cannot be used as a record.
//! Not by agreement, but because it is useless to apply.

use std::io::{BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use stellwerk_cli::build_runner::{
    apply_gate_decision, serve_gate_until_stopped_logged, wake, HostRefusal,
};
use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::gate::{CallRequest, ContentDigest};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_task::m5::gate_channel::{
    decide_request, AllowBasis, GateAnswer, GateChannel, GatePolicy, GateRequest, PolicyVerdict,
};
use stellwerk_task::m5::session_identity::{
    Adjudication, CodemodeState, SessionDescription, ToolSet,
};

fn binding() -> ModelBinding {
    ModelBinding {
        id: "b1".to_owned(),
        provider: "neuraldeep".to_owned(),
        model_id: "qwen3.6-unlim-xl-noreason".to_owned(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 138_336,
        max_output: 41_500,
        budget_tokens_per_task: 100_000,
    }
}

/// The risk table allows R1: write request with full argument and digest.
struct WriteRisk;

impl GatePolicy for WriteRisk {
    fn request_for(&self, call: &Adjudication) -> Option<CallRequest> {
        Some(CallRequest {
            tool: call.tool.clone(),
            module: "host-tools".to_owned(),
            risk: ToolRisk::Classified(RiskClass::R1),
            caller: PolicyLevel::L2Contributor,
            data: DataClass::Public,
            model: binding(),
            interactive: false,
        })
    }

    fn decide_call(&self, call: &Adjudication, _path: Option<&str>) -> PolicyVerdict {
        match self.request_for(call) {
            Some(request) => PolicyVerdict::Evaluated {
                request,
                basis: AllowBasis::RiskTable,
            },
            None => PolicyVerdict::Unclassified,
        }
    }
}

fn session(held: &[&str]) -> SessionDescription {
    SessionDescription::new(
        "host-tools",
        &std::env::temp_dir(),
        ToolSet::listed(held).expect("tool set"),
        Duration::from_secs(60),
        CodemodeState::AbsentAfterConfigLoad,
    )
    .expect("session description")
}

fn request(tool: &str, path: &str, argument: &str, claimed: &ContentDigest) -> GateRequest {
    GateRequest {
        kind: "tool_call".to_owned(),
        tool: tool.to_owned(),
        parent_tool_call_id: None,
        path: Some(path.to_owned()),
        argument: Some(argument.to_owned()),
        content_digest: Some(claimed.as_hex().to_owned()),
    }
}

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn scratch(name: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("sw-a02-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).expect("Workstation");
    root
}

type Decision = stellwerk_task::m5::gate_channel::GateDecision;

fn decide(tool: &str, path: &str, argument: &str, claimed: &ContentDigest) -> Decision {
    decide_request(
        &session(&["read", "write", "edit"]),
        &WriteRisk,
        &request(tool, path, argument, claimed),
    )
}

#[test]
fn write_with_mismatched_digest_is_refused() {
    let root = scratch("mismatch");
    std::fs::write(root.join("src/note.txt"), b"original").expect("file");
    // The digest is one byte, but it comes in another: the gate must refuse, and the host —
    // do not write. "Path is allowed" does not mean "content is the same".
    let claimed = ContentDigest::of(b"authorized bytes");
    let decision = decide("write", "src/note.txt", "attacker bytes", &claimed);

    assert!(
        matches!(decision.answer(), GateAnswer::Deny { .. }),
        "Mismatched digest — refusal, not a mode: {:?}",
        decision.answer()
    );
    let refused = apply_gate_decision(&root, &decision).expect_err("Host should not write");
    assert!(
        matches!(refused, HostRefusal::NotAuthorized { .. }),
        "Named refusal: {refused:?}"
    );
    assert_eq!(
        std::fs::read(root.join("src/note.txt")).expect("File present"),
        b"original",
        "File not modified"
    );
}

#[test]
fn authorized_write_leaves_the_authorized_digest() {
    let root = scratch("authorized");
    std::fs::write(root.join("src/note.txt"), b"before").expect("file");
    let body = "after: authorized bytes";
    let claimed = ContentDigest::of(body.as_bytes());
    let decision = decide("write", "src/note.txt", body, &claimed);

    assert!(
        matches!(decision.answer(), GateAnswer::Authorized { .. }),
        "Authorized record signed with digest: {:?}",
        decision.answer()
    );
    let written = apply_gate_decision(&root, &decision).expect("Authorized record");
    assert_eq!(written.digest, claimed.as_hex(), "Digest of the record");

    let file = std::fs::read(root.join("src/note.txt")).expect("File after recording");
    assert_eq!(
        ContentDigest::of(&file).as_hex(),
        claimed.as_hex(),
        "The digest of the file equals authorized."
    );
}

#[test]
fn a_path_outside_the_workspace_is_refused_without_writing() {
    let root = scratch("escape");
    let name = root
        .file_name()
        .expect("The name of the directory.")
        .to_string_lossy()
        .into_owned();
    let outside = format!("../{name}-outside.txt");
    let body = "escape";
    let claimed = ContentDigest::of(body.as_bytes());
    let decision = decide("write", &outside, body, &claimed);

    let refused = apply_gate_decision(&root, &decision).expect_err("Exceeds the workspace.");
    assert!(
        matches!(refused, HostRefusal::OutsideWorkspace { .. }),
        "Named refusal: {refused:?}"
    );
    assert!(
        !root
            .parent()
            .expect("Parent.")
            .join(format!("{name}-outside.txt"))
            .exists(),
        "File outside the workspace is not created."
    );
}

#[test]
fn authorized_gate_decision_is_applied_by_the_host() {
    let root = scratch("served");
    std::fs::write(root.join("src/note.txt"), b"before").expect("file");
    let channel = GateChannel::bind(&root).expect("gate channel");
    let socket = channel.socket().to_path_buf();
    let stop = AtomicBool::new(false);
    let held = session(&["read", "write", "edit"]);
    let policy = WriteRisk;
    let body = "after: the host applied the authorized write";
    let claimed = ContentDigest::of(body.as_bytes());
    let frame = serde_json::json!({
        "kind": "tool_call",
        "tool": "write",
        "parent_tool_call_id": null,
        "path": "src/note.txt",
        "argument": body,
        "content_digest": claimed.as_hex(),
    });

    std::thread::scope(|scope| {
        let servant =
            scope.spawn(|| serve_gate_until_stopped_logged(&channel, &held, &policy, &stop, &root));
        let mut stream = UnixStream::connect(&socket).expect("The client connects.");
        stream
            .write_all(format!("{frame}\n").as_bytes())
            .expect("The request is recorded.");
        stream
            .shutdown(Shutdown::Write)
            .expect("The record is closed.");
        let answers: Vec<GateAnswer> = BufReader::new(stream)
            .lines()
            .map(|line| {
                serde_json::from_str(&line.expect("The answer is read."))
                    .expect("The answer is a frame.")
            })
            .collect();
        assert_eq!(answers.len(), 1, "Exactly one answer: {answers:?}");
        assert!(
            matches!(answers[0], GateAnswer::Authorized { .. }),
            "The gate authorized the recording: {answers:?}"
        );
        stop.store(true, Ordering::SeqCst);
        wake(&socket).expect("awakening");
        let (served, gate) = servant
            .join()
            .expect("The gate's stream")
            .expect("gate service");
        assert_eq!(served, 1, "The request was processed");
        assert_eq!(gate, answers, "The decision journal matches the answer");
    });

    let written = std::fs::read(root.join("src/note.txt")).expect("File after recording");
    assert_eq!(
        written,
        body.as_bytes(),
        "The file was modified by the host"
    );
    assert_eq!(
        ContentDigest::of(&written).as_hex(),
        claimed.as_hex(),
        "The digest after recording equals the authorized one"
    );
}
