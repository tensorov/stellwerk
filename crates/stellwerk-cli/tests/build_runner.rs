//! N2-00h3b: platform Build — copy without history, policy C and service channels.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

#[cfg(feature = "real-pi")]
use std::collections::VecDeque;
#[cfg(feature = "real-pi")]
use std::sync::Mutex;

#[cfg(feature = "real-pi")]
use serde_json::json;
use stellwerk_cli::build_runner::{
    answer_text, build_args, copy_workspace, gate_summary, prompt, serve_gate_until_stopped,
    serve_model_until_stopped, wake, BuildPolicy, BUILD_HELD, BUILD_MODULE, BUILD_OFFERED,
};
#[cfg(feature = "real-pi")]
use stellwerk_cli::build_runner::{run_build, BuildRun};
use stellwerk_cli::plan::BuildRequest;
use stellwerk_gateway::gate::decide;
#[cfg(feature = "real-pi")]
use stellwerk_gateway::gate::ContentDigest;
use stellwerk_task::m5::gate_channel::{GateAnswer, GateChannel, GatePolicy, PolicyVerdict};
#[cfg(feature = "real-pi")]
use stellwerk_task::m5::model_transport::TurnRequest;
use stellwerk_task::m5::model_transport::{
    BackendError, Frame, ModelBackend, ModelProxy, TurnMessage,
};
use stellwerk_task::m5::session_identity::{CodemodeState, SessionDescription, ToolSet};

static SEQ: AtomicUsize = AtomicUsize::new(0);

fn scratch(name: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("sw-h3b-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("The directory is being scanned.");
    root
}

fn binding() -> stellwerk_core::contract::ModelBinding {
    serde_json::from_str(
        r#"{"id":"b1","provider":"neuraldeep","model_id":"qwen3.6-unlim-xl-noreason","data_class":"public","retention":"first_party","context_window":138336,"max_output":41500,"budget_tokens_per_task":100000}"#,
    )
    .expect("binding")
}

fn session(held: &[&str]) -> SessionDescription {
    SessionDescription::new(
        "build-1",
        Path::new("/tmp"),
        ToolSet::listed(held).expect("tool set"),
        Duration::from_secs(60),
        CodemodeState::AbsentAfterConfigLoad,
    )
    .expect("session description")
}

fn verdict_for(tool: &str) -> String {
    let policy = BuildPolicy { model: binding() };
    let adjudication = session(&["read", "bash", "edit", "patch"])
        .adjudicate(tool, None)
        .expect("tool in set");
    let request = policy
        .request_for(&adjudication)
        .expect("policy always answers");
    format!("{:?}", decide(&request))
}

/// History does not go into the sandbox: it was not there, not 'they deleted it'.
#[test]
fn a_workspace_copy_carries_no_history() {
    let root = scratch("copy");
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".git")).expect(".git");
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    std::fs::create_dir_all(repo.join("src")).expect("src");
    std::fs::write(repo.join("src/lib.rs"), "fn main() {}\n").expect("lib.rs");
    std::fs::write(repo.join("Cargo.toml"), "[package]\n").expect("manifest");

    let dest = root.join("work");
    copy_workspace(&repo, &dest).expect("copy");

    assert!(!dest.join(".git").exists(), "history not copied");
    assert_eq!(
        std::fs::read_to_string(dest.join("src/lib.rs")).expect("file"),
        "fn main() {}\n"
    );
    assert!(dest.join("Cargo.toml").is_file(), "manifest present");
}

/// End-to-end acceptance is allowed, but the wrapper is denied.
#[test]
fn read_is_allowed_and_the_shell_is_denied() {
    assert_eq!(verdict_for("read"), "Allow");
    let shell = verdict_for("bash");
    assert!(shell.starts_with("Deny"), "gate wrapper forbidden: {shell}");
    assert!(shell.contains("R5"), "reason class name: {shell}");
}

/// An instrument outside the trusted registry is denied with a reason, not silently. `Deny`.
#[test]
fn an_unknown_tool_is_denied_with_a_reason() {
    let unknown = verdict_for("patch");
    assert!(unknown.starts_with("Deny"), "{unknown}");
    assert!(
        unknown.contains("unclassified_tool"),
        "reason name: {unknown}"
    );
}

/// The servant leaves the gate by flag and empty connection, not hanging in. `accept`.
#[test]
fn the_gate_servant_stops_on_a_wake_connection() {
    let root = scratch("gate");
    let channel = GateChannel::bind(&root).expect("gate channel");
    let socket = channel.socket().to_path_buf();
    let stop = AtomicBool::new(false);
    let policy = BuildPolicy { model: binding() };
    let held = session(&["read"]);

    std::thread::scope(|scope| {
        let servant = scope.spawn(|| {
            serve_gate_until_stopped(&channel, &held, &policy, &stop).expect("gate service")
        });
        stop.store(true, Ordering::SeqCst);
        wake(&socket).expect("awakening");
        assert_eq!(
            servant.join().expect("Stream"),
            0,
            "No requests were received"
        );
    });
}

struct Silent;

impl ModelBackend for Silent {
    fn turn(&self, _messages: &[TurnMessage]) -> Result<Vec<Frame>, BackendError> {
        Err(BackendError {
            message: "Canary does not go to the model".to_string(),
        })
    }
}

/// The stop contract for the model channel.
#[test]
fn the_model_servant_stops_on_a_wake_connection() {
    let root = scratch("model");
    let proxy = ModelProxy::bind(&root).expect("Model channel");
    let socket = proxy.socket().to_path_buf();
    let stop = AtomicBool::new(false);

    std::thread::scope(|scope| {
        let servant = scope
            .spawn(|| serve_model_until_stopped(&proxy, &Silent, &stop).expect("Model service"));
        stop.store(true, Ordering::SeqCst);
        wake(&socket).expect("awakening");
        assert_eq!(servant.join().expect("Stream"), 0, "No flows");
    });
}

/// The module that the gate sees instruments by its name is not the name of the agent process.
#[test]
fn the_gate_speaks_for_the_build_module() {
    assert_eq!(BUILD_MODULE, "stellwerk-build");
}

#[cfg(feature = "real-pi")]
/// Model responses in sequence. An empty queue is not a run denial: the agent could finish earlier.
struct Scripted(Mutex<VecDeque<Vec<Frame>>>);

#[cfg(feature = "real-pi")]
impl ModelBackend for Scripted {
    fn turn(&self, _messages: &[TurnMessage]) -> Result<Vec<Frame>, BackendError> {
        let mut queue = self.0.lock().expect("Queue");
        Ok(queue.pop_front().unwrap_or_else(|| {
            vec![Frame::Text {
                text: "Ready".to_string(),
            }]
        }))
    }

    // Build offers read, edit, write: the scenario takes the step along with the set.
    fn turn_request(&self, request: &TurnRequest) -> Result<Vec<Frame>, BackendError> {
        self.turn(&request.messages)
    }
}

fn request() -> BuildRequest {
    BuildRequest {
        goal: "Add a line".to_string(),
        allowed_changes: vec!["src/lib.rs".to_string()],
        acceptance: vec!["Test passes".to_string()],
        checks: vec!["cargo test".to_string()],
    }
}

#[cfg(feature = "real-pi")]
fn pi() -> PathBuf {
    let home = std::env::var_os("HOME").expect("HOME is set");
    let launcher = std::env::var_os("PI_BIN").map_or_else(
        || PathBuf::from(home).join(".pi/agent/bin/pi"),
        PathBuf::from,
    );
    assert!(launcher.is_file(), "No {}Set PI_BIN", launcher.display());
    launcher
}

#[cfg(feature = "real-pi")]
fn extension() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../stellwerk-task/pi/stellwerk_transport.ts")
}

#[cfg(feature = "real-pi")]
fn repo(name: &str) -> (PathBuf, PathBuf) {
    let root = scratch(name);
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".git")).expect(".git");
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    std::fs::create_dir_all(repo.join("src")).expect("src");
    std::fs::write(repo.join("src/lib.rs"), "pub fn one() -> u8 { 1 }\n").expect("lib.rs");
    (repo, root.join("run"))
}

/// C: `pi` It starts really in the sandbox and speaks through our channel.
#[cfg(feature = "real-pi")]
#[test]
fn the_build_runs_pi_through_our_channels() {
    let (repo, root) = repo("run");
    let backend = Scripted(Mutex::new(VecDeque::from([vec![Frame::Text {
        text: "pong".to_string(),
    }]])));
    let outcome = run_build(
        BuildRun {
            request: &request(),
            repo: &repo,
            root: &root,
            extension: &extension(),
            pi: &pi(),
        },
        &backend,
    )
    .expect("Run");

    assert!(
        outcome.output.contains("pong"),
        "Output pi: {}",
        outcome.output
    );
    assert!(
        outcome.model_turns >= 1,
        "Model steps: {}",
        outcome.model_turns
    );
    assert!(
        !root.join("work/.git").exists(),
        "History did not go into sandbox"
    );
}

/// Models offer exactly what they can call: the wrappers are not in the list.
#[test]
fn the_build_does_not_offer_bash() {
    assert_eq!(BUILD_OFFERED.to_vec(), vec!["read", "edit", "write"]);

    let args = build_args(Path::new("/tmp/stellwerk_transport.ts"));
    assert!(
        args.iter().any(|arg| arg == "--no-builtin-tools"),
        "Read/Write — built-in, no explicit list needed: {args:?}"
    );
    assert!(
        !args.iter().any(|arg| arg == "--tools"),
        "Filtered list is not passed: {args:?}"
    );
    let at = args
        .iter()
        .position(|arg| arg == "-e")
        .expect("Extension named explicitly");
    assert_eq!(
        args.get(at + 1).map(String::as_str),
        Some("/tmp/stellwerk_transport.ts"),
        "arguments: {args:?}"
    );
    assert!(
        !args.iter().any(|arg| arg == "bash"),
        "wrapper not provided: {args:?}"
    );
}

/// The wrapper is not offered, but the gate remembers it: R5 is a denial at the level, distinguishable.
/// There is no "tool" in the set. Otherwise, it would be an unknown permission.
#[test]
fn bash_stays_a_gate_level_deny() {
    assert!(
        BUILD_HELD.contains(&"bash"),
        "gate holds bash: {BUILD_HELD:?}"
    );

    let policy = BuildPolicy { model: binding() };
    let call = session(BUILD_HELD)
        .adjudicate("bash", None)
        .expect("bash is part of the gate set:");
    let PolicyVerdict::Evaluated { request, .. } = policy.decide_call(&call, None) else {
        panic!("expected solution for bash:");
    };
    let denied = decide(&request);
    assert!(
        matches!(denied, stellwerk_gateway::gate::Verdict::Deny { .. }),
        "bash: {denied:?}"
    );

    assert!(
        session(BUILD_HELD).adjudicate("nope", None).is_err(),
        "tool outside the set — absence, not R5-denial:"
    );
}

fn adjudicate(tool: &str) -> stellwerk_task::m5::session_identity::Adjudication {
    session(&["read", "bash", "edit", "write"])
        .adjudicate(tool, None)
        .expect("tool in set")
}

/// The record is authorized at level R1, and the path it came from does not invalidate: the path is the call sequence, not the second filter. The trait's default would have denied this, so we check explicitly.
/// The wrapper remains at level R5: the level does not match what is authorized by the plan, and the denial is unconditional.
#[test]
fn an_edit_is_allowed_by_level_and_the_path_does_not_revoke_it() {
    let policy = BuildPolicy { model: binding() };
    let call = adjudicate("edit");
    let verdict = policy.decide_call(&call, Some("src/lib.rs"));
    let PolicyVerdict::Evaluated { request, .. } = verdict else {
        panic!("expected solution: {verdict:?}");
    };
    assert!(
        matches!(decide(&request), stellwerk_gateway::gate::Verdict::Allow),
        "R1 permission granted:"
    );

    let call = adjudicate("write");
    let verdict = policy.decide_call(&call, None);
    let PolicyVerdict::Evaluated { request, .. } = verdict else {
        panic!("expected solution: {verdict:?}");
    };
    assert!(matches!(
        decide(&request),
        stellwerk_gateway::gate::Verdict::Allow
    ));
}

/// The wrapper remains at level R5: the level does not match what is authorized by the plan, and the denial is unconditional.
/// The live run: the permission remains in the journal, not just in the request counter.
#[test]
fn the_shell_stays_denied_at_r5() {
    let policy = BuildPolicy { model: binding() };
    let verdict = policy.decide_call(&adjudicate("bash"), Some("src/lib.rs"));
    let PolicyVerdict::Evaluated { request, .. } = verdict else {
        panic!("expected solution: {verdict:?}");
    };
    let denied = decide(&request);
    assert!(
        matches!(denied, stellwerk_gateway::gate::Verdict::Deny { .. }),
        "bash: {denied:?}"
    );
}

/// Full run: the permission is authorized at level R1 and reaches a one-time copy. The input scheme is real: Pi checks the arguments before the hook call, and the frame does not go past the gate.
#[cfg(feature = "real-pi")]
#[test]
fn the_build_logs_an_allowed_read() {
    let (repo, root) = repo("edit");
    let call = Frame::ToolCall {
        id: "call-1".to_string(),
        name: "read".to_string(),
        input: json!({ "path": "src/lib.rs" }),
    };
    let backend = Scripted(Mutex::new(VecDeque::from([
        vec![call],
        vec![Frame::Text {
            text: "ok".to_string(),
        }],
    ])));
    let outcome = run_build(
        BuildRun {
            request: &request(),
            repo: &repo,
            root: &root,
            extension: &extension(),
            pi: &pi(),
        },
        &backend,
    )
    .expect("Run");

    assert!(
        outcome
            .gate
            .iter()
            .any(|answer| matches!(answer, GateAnswer::Allow { tool } if tool == "read")),
        "gate log: {:?}",
        outcome.gate
    );
}

/// Full run: the permission is authorized at level R1 and reaches a one-time copy. The input scheme is real: Pi checks the arguments before the hook call, and the frame does not go past the gate.
/// The input scheme is real: Pi checks the arguments before the hook call, and the frame does not go past the gate. `edits`
/// The input scheme is real: Pi checks the arguments before the hook call, and the frame does not go past the gate.
#[cfg(feature = "real-pi")]
#[test]
fn an_edit_reaches_the_copy_and_the_gate_authorizes_it() {
    let (repo, root) = repo("write");
    let call = Frame::ToolCall {
        id: "call-1".to_string(),
        name: "edit".to_string(),
        input: json!({
            "path": "src/lib.rs",
            "edits": [{
                "oldText": "pub fn one() -> u8 { 1 }",
                "newText": "pub fn one() -> u8 { 2 }"
            }]
        }),
    };
    let backend = Scripted(Mutex::new(VecDeque::from([
        vec![call],
        vec![Frame::Text {
            text: "ok".to_string(),
        }],
    ])));
    let outcome = run_build(
        BuildRun {
            request: &request(),
            repo: &repo,
            root: &root,
            extension: &extension(),
            pi: &pi(),
        },
        &backend,
    )
    .expect("Run");

    let scope = outcome
        .gate
        .iter()
        .find_map(|answer| match answer {
            GateAnswer::Authorized { tool, scope } if tool == "edit" => Some(scope.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected Authorized for edit: {:?}", outcome.gate));
    let digest = scope
        .strip_prefix("src/lib.rs#sha256:")
        .unwrap_or_else(|| panic!("scope defines the path and digest: {scope}"));
    assert!(
        ContentDigest::parse(digest).is_ok(),
        "digest in scope is 64 hex: {scope}"
    );
    assert!(
        !outcome.output.contains("gate_denied"),
        "gate did not refuse: {}",
        outcome.output
    );
    let edited = std::fs::read_to_string(root.join("work/src/lib.rs")).expect("copy is in place:");
    assert!(edited.contains("{ 2 }"), "change in copy: {edited}");
    let original = std::fs::read_to_string(repo.join("src/lib.rs")).expect("repository");
    assert!(
        original.contains("{ 1 }"),
        "repository is not touched: {original}"
    );
}

/// C: The candidate is not built from workspace bytes, but from the repository history. After
/// the modification, exactly the modified file with the digest of the actual bytes; unchanged
/// manifest, extension copy, and `.git` in the candidate do not enter.
#[cfg(feature = "real-pi")]
#[test]
fn candidate_contains_only_changed_workspace_files() {
    let (repo, root) = repo("candidate");
    let call = Frame::ToolCall {
        id: "call-1".to_string(),
        name: "edit".to_string(),
        input: json!({
            "path": "src/lib.rs",
            "edits": [{
                "oldText": "pub fn one() -> u8 { 1 }",
                "newText": "pub fn one() -> u8 { 2 }"
            }]
        }),
    };
    let backend = Scripted(Mutex::new(VecDeque::from([
        vec![call],
        vec![Frame::Text {
            text: "ok".to_string(),
        }],
    ])));
    let outcome = run_build(
        BuildRun {
            request: &request(),
            repo: &repo,
            root: &root,
            extension: &extension(),
            pi: &pi(),
        },
        &backend,
    )
    .expect("Run");

    let expected = ContentDigest::of(b"pub fn one() -> u8 { 2 }\n");
    assert_eq!(
        outcome.candidate.len(),
        1,
        "candidate: {:?}",
        outcome.candidate
    );
    let entry = &outcome.candidate[0];
    assert_eq!(
        entry.path, "src/lib.rs",
        "candidate: {:?}",
        outcome.candidate
    );
    assert_eq!(entry.digest, expected.as_hex(), "digest of actual bytes");

    let paths: Vec<&str> = outcome
        .candidate
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert!(
        !paths.iter().any(|path| path.contains(".git")),
        "history not in candidate: {paths:?}"
    );
    assert!(
        !paths.contains(&"stellwerk_transport.ts"),
        "copy extension — state of harness, not modified: {paths:?}"
    );
    assert!(
        paths.iter().all(|path| {
            let candidate = Path::new(path);
            !candidate.is_absolute()
                && !candidate
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
        }),
        "paths are only relative and without `..`: {paths:?}"
    );
}

/// The status line names the solution, not just the number of solutions: "No one asked".
/// "They should read differently."
#[test]
fn the_gate_summary_names_each_decision() {
    assert_eq!(gate_summary(&[]), "no decisions");
    let summary = gate_summary(&[
        GateAnswer::Allow {
            tool: "read".to_string(),
        },
        GateAnswer::Deny {
            tool: "bash".to_string(),
            reason: "risk_denied: R5".to_string(),
        },
    ]);
    assert_eq!(summary, "allowed(read) · denied(bash:risk_denied: R5)");
}

/// Invitation requires work, not repetition: without this, the model finishes the move.
/// Text, and the gate doesn't see any request.
#[test]
fn the_build_prompt_asks_for_the_work_not_a_description() {
    let text = prompt(&request());
    assert!(text.contains("execute"), "invitation: {text}");
    assert!(text.contains("edit"), "named tool: {text}");
    assert!(text.contains("src/lib.rs"), "named allowed changes: {text}");
}

/// The output Build — the JSON stream, and its start is the session header, not the model's response.
/// Printing the prefix meant showing what the agent said, not what it printed.
#[test]
fn the_build_answer_is_the_last_assistant_message() {
    let stream = concat!(
        "{\"type\":\"session\",\"id\":\"01a1\",\"cwd\":\"/tmp/x\"}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"task\"}}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"rule\"}]}}\n",
        "{\"type\":\"message\",\"message\":{\"role\":\"assistant\",\"text\":\"Ready\"}}\n"
    );
    assert_eq!(answer_text(stream), "Ready");
    assert_eq!(answer_text("not json"), "not json");
}
