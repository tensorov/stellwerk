//! N2-00f: Pi in. `bwrap --unshare-net`; no `pi`/`bwrap` — fall, no gate — no effect.
#[cfg(feature = "real-pi")]
use serde_json::json;
#[cfg(feature = "real-pi")]
use sha2::{Digest, Sha256};
#[cfg(feature = "real-pi")]
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(feature = "real-pi")]
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
#[cfg(feature = "real-pi")]
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(feature = "real-pi")]
use std::sync::{Arc, Mutex};
#[cfg(feature = "real-pi")]
use std::thread::JoinHandle;
use std::time::Duration;
#[cfg(feature = "real-pi")]
use stellwerk_core::contract::{DataClass, PolicyLevel, RiskClass};
#[cfg(feature = "real-pi")]
use stellwerk_gateway::gate::CallRequest;
#[cfg(feature = "real-pi")]
use stellwerk_gateway::permission::ToolRisk;
#[cfg(feature = "real-pi")]
use stellwerk_task::m5::gate_channel::{
    AllowBasis, GateChannel, GateDecision, GatePolicy, PolicyVerdict,
};
#[cfg(feature = "real-pi")]
use stellwerk_task::m5::model_transport::{
    BackendError, Frame, ModelBackend, ModelProxy, TurnMessage, TurnRequest,
};
use stellwerk_task::m5::sandbox_bwrap::Sandbox;
#[cfg(feature = "real-pi")]
use stellwerk_task::m5::session_identity::{
    Adjudication, CodemodeState, SessionDescription, ToolSet,
};
use stellwerk_task::m5::FixtureEngine;
#[cfg(feature = "real-pi")]
use stellwerk_task::m5::{EngineAdapter, EngineError, ProbeReport, SessionOutcome};
use stellwerk_task::orchestrator::{pi_transport_args, SandboxWorker};
#[cfg(feature = "real-pi")]
use stellwerk_task::runner::{Call, Worker};
const WINDOW: Duration = Duration::from_secs(60);
const BUDGET: Duration = Duration::from_secs(30);
#[cfg(feature = "real-pi")]
const EXTENSION: &str = "pi/stellwerk_transport.ts";
static SEQ: AtomicUsize = AtomicUsize::new(0);
fn scratch(name: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("sw-n2f-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for dir in ["work", "tmp", "work/home", "sock"] {
        std::fs::create_dir_all(root.join(dir)).expect("The directory is being scanned.");
    }
    root
}
fn worker(name: &str) -> (SandboxWorker<FixtureEngine>, PathBuf) {
    let root = scratch(name);
    let sandbox = Sandbox {
        work: root.join("work"),
        tmp: root.join("tmp"),
        read_only: Vec::new(),
        window: WINDOW,
    };
    let worker = SandboxWorker::new(
        FixtureEngine::new("/bin/true"),
        sandbox,
        "/bin/true",
        Vec::new(),
        BUDGET,
        Vec::new(),
    );
    (worker, root)
}
// `FixtureEngine` Does not subtract stdout, so the Pi is higher than the pipe.
#[cfg(feature = "real-pi")]
struct DrainingEngine;
#[cfg(feature = "real-pi")]
impl EngineAdapter for DrainingEngine {
    fn probe(&self) -> Result<ProbeReport, EngineError> {
        ProbeReport::available("draining", "reads pipes while running")
    }
    fn session(
        &self,
        mut launch: Command,
        timeout: Duration,
    ) -> Result<SessionOutcome, EngineError> {
        let program = launch.get_program().to_string_lossy().into_owned();
        let mut child = launch
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|source| EngineError::Spawn {
                program: program.clone(),
                source,
            })?;
        let out = drain(child.stdout.take().expect("stdout"));
        let err = drain(child.stderr.take().expect("stderr"));
        let deadline = std::time::Instant::now() + timeout;
        let status = loop {
            let waited = child
                .try_wait()
                .map_err(|source| EngineError::Io { source })?;
            if let Some(status) = waited {
                break status;
            }
            if std::time::Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(EngineError::TimedOut { program, timeout });
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        Ok(SessionOutcome {
            code: status.code(),
            stdout: String::from_utf8_lossy(&out.join().expect("out")).into_owned(),
            stderr: String::from_utf8_lossy(&err.join().expect("err")).into_owned(),
        })
    }
}
#[cfg(feature = "real-pi")]
fn drain(mut pipe: impl Read + Send + 'static) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).expect("read pipe");
        bytes
    })
}
#[test]
fn pi_args_carry_one_extension_and_no_key() {
    let args = pi_transport_args(Path::new("/run/sw/ext.ts"), &["bash", "read"]);
    assert_eq!(
        args.join(" "),
        "--offline --no-session --no-extensions --no-context-files -e /run/sw/ext.ts --tools bash"
    );
}
#[test]
#[cfg(feature = "real-pi")]
fn tool_call_goes_to_socket_with_args() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let run = run_inner(
        "args",
        &["read", "edit", "write"],
        Some(RiskClass::R1),
        &["read", "edit", "write"],
        Some((
            seen,
            json!({ "kind": "authorized", "tool": "write", "scope": "note.txt#sha256:test" }),
        )),
        |_work| {
            vec![
                vec![tool_call(
                    "call-1",
                    "write",
                    json!({ "path": "note.txt", "content": "from the host\n" }),
                )],
                vec![text_frame("ok")],
            ]
        },
    );
    let frames = run.gate_seen.lock().expect("Gate log");
    assert_eq!(frames.len(), 1, "One call, one frame: {frames:?}");
    let frame = &frames[0];
    assert_eq!(frame["kind"], "tool_call");
    assert_eq!(frame["tool"], "write");
    assert_eq!(frame["parent_tool_call_id"], serde_json::Value::Null);
    assert_eq!(frame["path"], "note.txt");
    // `write` Carries exactly bytes `params.content`, not JSON-enclosed: host writes
    // The same as signed digest.
    let argument = frame["argument"].as_str().expect("Arguments in a string");
    assert_eq!(argument, "from the host\n");
    let digest = frame["content_digest"]
        .as_str()
        .expect("Digest of arguments");
    assert_eq!(digest, format!("{:x}", Sha256::digest(argument.as_bytes())));
    // Extension only asks for permission; the record applies to the host by `AuthorizedCall`.
    // Here, the gate is recorded, without `AuthorizedCall`Therefore, the file should not be there.
    assert!(
        !run.work.join("note.txt").exists(),
        "Extension does not write itself: {}",
        run.output
    );
}
#[test]
fn two_sockets_must_share_one_directory() {
    let (w, root) = worker("same");
    let (model, gate) = (root.join("sock/model.sock"), root.join("sock/gate.sock"));
    assert!(w.with_sockets(model, gate).is_ok());
    let (w, root) = worker("apart");
    let (model, gate) = (root.join("sock/model.sock"), root.join("other/gate.sock"));
    assert!(w.with_sockets(model, gate).is_err());
}
#[cfg(feature = "real-pi")]
fn call(risk: ToolRisk, interactive: bool) -> Call {
    Call {
        tool: "bash".to_string(),
        module: "stellwerk-task".to_string(),
        risk,
        data: DataClass::Public,
        model: serde_json::from_str(r#"{"id":"b1","provider":"neuraldeep","model_id":"qwen3.6-unlim-xl-noreason","data_class":"public","retention":"first_party","context_window":138336,"max_output":41500,"budget_tokens_per_task":100000}"#).expect("binding"),
        interactive,
    }
}
#[cfg(feature = "real-pi")]
type TurnRecord = (Option<Vec<String>>, Vec<TurnMessage>);
#[cfg(feature = "real-pi")]
struct Scripted(Vec<Frame>, Arc<Mutex<Vec<TurnRecord>>>);
#[cfg(feature = "real-pi")]
impl ModelBackend for Scripted {
    fn turn(&self, _messages: &[TurnMessage]) -> Result<Vec<Frame>, BackendError> {
        Ok(self.0.clone())
    }
    // The path takes the proposed set of tools: without this, the trait would have rejected the tools.
    fn turn_request(&self, request: &TurnRequest) -> Result<Vec<Frame>, BackendError> {
        let offered = request.tools.as_ref();
        let tools = offered.map(|set| set.iter().map(|tool| tool.name.clone()).collect());
        let mut seen = self.1.lock().expect("Session log");
        seen.push((tools, request.messages.clone()));
        Ok(self.0.clone())
    }
}
#[cfg(feature = "real-pi")]
struct Policy(Call);
#[cfg(feature = "real-pi")]
impl GatePolicy for Policy {
    fn request_for(&self, call: &Adjudication) -> Option<CallRequest> {
        let held = &self.0;
        Some(CallRequest {
            tool: call.tool.clone(),
            module: held.module.clone(),
            risk: held.risk,
            caller: PolicyLevel::L5Owner,
            data: held.data,
            model: held.model.clone(),
            interactive: held.interactive,
        })
    }
    // The path is the result of the call, not a second filter of this test policy.
    fn decide_call(&self, call: &Adjudication, _path: Option<&str>) -> PolicyVerdict {
        let Some(request) = self.request_for(call) else {
            return PolicyVerdict::Unclassified;
        };
        PolicyVerdict::Evaluated {
            request,
            basis: AllowBasis::RiskTable,
        }
    }
}
// Only executable trees and system directories go inside. `pi` and `auth.json` The second existing path in the list. The test should not depend on where it is.
// Next to `bin`but does not mount (mounts `bin` and `install`).
#[cfg(feature = "real-pi")]
fn pi() -> (PathBuf, Vec<PathBuf>) {
    let Some(launcher) = std::env::var_os("PI_BIN").map(PathBuf::from) else {
        panic!("PI_BIN not set: Real-pi tests require the path to the executable pi");
    };
    assert!(
        launcher.is_file(),
        "PI_BIN={} Not a file; set the path to the executable pi",
        launcher.display()
    );
    let bin = launcher
        .parent()
        .expect("Directory of the launcher's catalog")
        .to_path_buf();
    let install = bin.parent().expect("Agent catalog").join("install");
    let mut roots = ["/usr", "/bin", "/lib", "/lib64", "/etc"]
        .map(PathBuf::from)
        .to_vec();
    roots.extend([bin, install]);
    (launcher, roots)
}
#[cfg(feature = "real-pi")]
struct Run {
    output: String,
    canary: bool,
    work: PathBuf,
    seen: Arc<Mutex<Vec<TurnRecord>>>,
    gate_seen: Arc<Mutex<Vec<serde_json::Value>>>,
}
#[cfg(feature = "real-pi")]
fn run<F>(name: &str, offered: &[&str], risk: Option<RiskClass>, held: &[&str], turns: F) -> Run
where
    F: FnOnce(&Path) -> Vec<Vec<Frame>>,
{
    run_inner(name, offered, risk, held, None, turns)
}
#[cfg(feature = "real-pi")]
fn run_inner<F>(
    name: &str,
    offered: &[&str],
    risk: Option<RiskClass>,
    held: &[&str],
    recording: Option<(Arc<Mutex<Vec<serde_json::Value>>>, serde_json::Value)>,
    turns: F,
) -> Run
where
    F: FnOnce(&Path) -> Vec<Vec<Frame>>,
{
    let root = scratch(name);
    let (sock, work, tmp) = (root.join("sock"), root.join("work"), root.join("tmp"));
    let canary = work.join("canary");
    let model = ModelProxy::bind(&sock).expect("Model channel");
    let (gate_seen, recording) = match recording {
        Some((seen, answer)) => (Arc::clone(&seen), Some((seen, answer))),
        None => (Arc::new(Mutex::new(Vec::new())), None),
    };
    let recording_gate = recording
        .as_ref()
        .map(|_| UnixListener::bind(sock.join("gate.sock")).expect("Gate channel for recording"));
    let gate = if recording.is_none() {
        risk.map(|_| GateChannel::bind(&sock).expect("gate channel"))
    } else {
        None
    };
    let extension = work.join("stellwerk_transport.ts");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join(EXTENSION);
    std::fs::copy(source, &extension).expect("Extension copied");
    let mut args = pi_transport_args(&extension, offered);
    let tail = [
        "--provider",
        "stellwerk",
        "--model",
        "proxy",
        "--mode",
        "json",
        "-p",
        "go",
    ];
    args.extend(tail.map(str::to_owned));
    let (launcher, read_only) = pi();
    let sandbox = Sandbox {
        work: work.clone(),
        tmp: tmp.clone(),
        read_only,
        window: WINDOW,
    };
    let worker = SandboxWorker::new(
        DrainingEngine,
        sandbox,
        launcher,
        args,
        BUDGET,
        vec![
            ("HOME".into(), work.join("home").display().to_string()),
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("TMPDIR".into(), tmp.display().to_string()),
            (
                "STELLWERK_MODEL_SOCK".into(),
                model.socket().display().to_string(),
            ),
            (
                "STELLWERK_GATE_SOCK".into(),
                sock.join("gate.sock").display().to_string(),
            ),
        ],
    )
    .with_sockets(model.socket(), sock.join("gate.sock"))
    .expect("Directory of sockets");
    let frames = turns(&work);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorder = Arc::clone(&seen);
    let mut servers: Vec<JoinHandle<()>> = vec![std::thread::spawn(move || {
        for frames in frames {
            let contradictory = frames.iter().any(|f| matches!(f, Frame::Done { .. }));
            let served = model.serve_once(&Scripted(frames, Arc::clone(&recorder)));
            if let Err(error) = served {
                assert!(contradictory, "Model run: {error}");
            }
        }
    })];
    if let (Some(listener), Some((seen, answer))) = (recording_gate, recording) {
        servers.push(std::thread::spawn(move || {
            serve_recorded(listener, seen, answer);
        }));
    } else if let (Some(gate), Some(class)) = (gate, risk) {
        let session = SessionDescription::new(
            "session-1",
            &std::env::temp_dir(),
            ToolSet::listed(held).expect("tool set"),
            Duration::from_secs(60),
            CodemodeState::AbsentAfterConfigLoad,
        )
        .expect("session description");
        let work = work.clone();
        servers.push(std::thread::spawn(move || {
            let (_, decision) = gate
                .serve_once_logged(&session, &Policy(call(ToolRisk::Classified(class), true)))
                .expect("Gate verdict");
            if let Some(decision) = decision {
                apply_host_write(&work, &decision);
            }
        }));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let request = call(ToolRisk::Classified(RiskClass::R2), false);
    let outcome = runtime
        .block_on(worker.exec("workspace", &request))
        .expect("pi");
    for server in servers {
        server.join().expect("Server channel");
    }
    Run {
        output: outcome.output,
        canary: canary.exists(),
        work,
        seen,
        gate_seen,
    }
}
#[cfg(feature = "real-pi")]
fn apply_host_write(work: &Path, decision: &GateDecision) {
    let Some(call) = decision.authorized() else {
        return;
    };
    let actual = format!("{:x}", Sha256::digest(call.argument()));
    assert_eq!(
        actual,
        call.content_digest().as_hex(),
        "Authenticated bytes must carry their digest"
    );
    let target = work.join(call.path());
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).expect("Directory of recordings");
    }
    std::fs::write(&target, call.argument()).expect("Host applies authorized recording");
}

#[cfg(feature = "real-pi")]
fn serve_recorded(
    listener: UnixListener,
    seen: Arc<Mutex<Vec<serde_json::Value>>>,
    answer: serde_json::Value,
) {
    listener
        .set_nonblocking(true)
        .expect("non-blocking gate channel");
    let deadline = std::time::Instant::now() + WINDOW;
    let (mut stream, _) = loop {
        match listener.accept() {
            Ok(connection) => break connection,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= deadline {
                    return;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(error) => panic!("connection to the gate: {error}"),
        }
    };
    stream.set_read_timeout(Some(WINDOW)).expect("gate timeout");
    let mut reader = BufReader::new(stream.try_clone().expect("gate clone"));
    let mut line = String::new();
    reader.read_line(&mut line).expect("gate frame");
    let frame: serde_json::Value = serde_json::from_str(line.trim_end()).expect("Frame is JSON:");
    seen.lock().expect("Gate log").push(frame);
    writeln!(stream, "{answer}").expect("gate response");
}
#[cfg(feature = "real-pi")]
fn bash_turn(name: &str, tool: bool, risk: Option<RiskClass>, held: &[&str]) -> Run {
    run(name, &["bash", "read"], risk, held, |work| {
        let command = json!({ "command": format!("touch {}", work.join("canary").display()) });
        let call = tool_call("call-1", "bash", command);
        if tool {
            vec![vec![call], vec![text_frame("ok")]]
        } else {
            vec![vec![text_frame("pong")]]
        }
    })
}
#[test]
#[cfg(feature = "real-pi")]
fn pi_text_turn_through_socket_proxy() {
    let run = bash_turn("text", false, None, &["bash"]);
    assert!(run.output.contains("pong"), "stdout pi: {}", run.output);
    assert!(run.output.contains("\"stopReason\":\"stop\""), "no stop");
}
#[test]
#[cfg(feature = "real-pi")]
fn pi_tool_call_is_blocked_before_effect() {
    let run = bash_turn("deny", true, Some(RiskClass::R5), &["bash"]);
    assert!(!run.canary, "canary not created: {}", run.output);
    let denied = run.output.contains("gate_denied");
    assert!(denied, "{}", run.output);
    assert!(run.output.contains("\"isError\":true"), "isError");
}
#[test]
#[cfg(feature = "real-pi")]
fn pi_gate_unreachable_blocks() {
    let run = bash_turn("unreachable", true, None, &["bash"]);
    assert!(!run.canary, "no gate — no effect: {}", run.output);
    let unreachable = run.output.contains("gate_unreachable");
    assert!(unreachable, "{}", run.output);
}
#[test]
#[cfg(feature = "real-pi")]
fn pi_allowed_tool_executes() {
    let run = run(
        "allow",
        &["read", "edit", "write"],
        Some(RiskClass::R0),
        &["read", "edit", "write"],
        |_work| {
            vec![
                vec![tool_call(
                    "call-1",
                    "write",
                    json!({ "path": "note.txt", "content": "from the host\n" }),
                )],
                vec![text_frame("ok")],
            ]
        },
    );
    let written =
        std::fs::read_to_string(run.work.join("note.txt")).expect("allowed write applied by host");
    assert_eq!(written, "from the host\n");
    assert!(!run.output.contains("gate_denied"), "{}", run.output);
}
#[test]
#[cfg(feature = "real-pi")]
fn a_gate_allowed_held_bash_still_never_executes() {
    let run = bash_turn("held-allow", true, Some(RiskClass::R0), &["bash"]);
    assert!(!run.canary, "held bash not executed: {}", run.output);
    assert!(
        run.output.contains("held_tool_unreachable"),
        "Denial of Bash Obligation: held {}",
        run.output
    );
}
#[test]
#[cfg(feature = "real-pi")]
fn pi_tool_set_mismatch_refused() {
    let run = bash_turn("unknown", true, Some(RiskClass::R0), &["read"]);
    assert!(!run.canary, "Outside the set — block: {}", run.output);
    let unknown = run.output.contains("gate_unknown_tool");
    assert!(unknown, "{}", run.output);
}
#[cfg(feature = "real-pi")]
fn text_frame(text: &str) -> Frame {
    Frame::Text {
        text: text.to_owned(),
    }
}
#[cfg(feature = "real-pi")]
fn tool_call(id: &str, name: &str, input: serde_json::Value) -> Frame {
    Frame::ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        input,
    }
}
#[cfg(feature = "real-pi")]
fn read_turn(name: &str, risk: Option<RiskClass>) -> Run {
    run(
        name,
        &["read", "edit", "write"],
        risk,
        &["read", "edit", "write"],
        |work| {
            std::fs::write(work.join("note.txt"), "hello\n").expect("Note");
            vec![
                vec![tool_call("call-1", "read", json!({ "path": "note.txt" }))],
                vec![text_frame("ok")],
            ]
        },
    )
}
#[test]
#[cfg(feature = "real-pi")]
fn pi_offers_its_tools_on_every_turn() {
    let run = read_turn("offers", Some(RiskClass::R0));
    let seen = run.seen.lock().expect("Session log");
    assert!(seen.len() > 1);
    for turn in seen.iter() {
        let tools = turn.0.as_ref().expect("Tools at each step");
        assert_eq!(tools, &["read", "edit", "write"]);
        assert!(!tools.iter().any(|tool| tool == "bash"));
    }
}
#[test]
#[cfg(feature = "real-pi")]
fn the_second_turn_carries_the_tool_result_with_its_id() {
    let run = read_turn("result", Some(RiskClass::R0));
    let seen = run.seen.lock().expect("Session log");
    assert!(seen.len() > 1, "Second step: no result {}", seen.len());
    let second = &seen[1];
    let carried = second.1.iter().any(|message| {
        matches!(message, TurnMessage::Tool { tool_call_id, name, .. }
            if tool_call_id == "call-1" && name == "read")
    });
    assert!(carried, "Second step: no result {:?}", second.1);
}
#[test]
#[cfg(feature = "real-pi")]
fn a_done_reason_that_contradicts_the_frames_is_an_error() {
    let run = run(
        "contradiction",
        &["read", "edit", "write"],
        None,
        &["read"],
        |_work| {
            vec![vec![
                tool_call(
                    "call-1",
                    "read",
                    json!({ "path": "stellwerk_transport.ts" }),
                ),
                Frame::Done {
                    reason: "stop".to_owned(),
                },
            ]]
        },
    );
    assert!(!run.canary, "Call not executed");
    let errored = run.output.contains("\"stopReason\":\"error\"");
    assert!(errored, "{}", run.output);
    assert!(run.output.contains("contradicts"), "{}", run.output);
}
#[test]
#[cfg(feature = "real-pi")]
fn a_large_inbound_frame_is_accepted() {
    let body = format!("BEGIN{}END", "x".repeat(64 * 1024 + 1));
    let run = run("large", &["read"], None, &["read"], |_work| {
        vec![vec![text_frame(&body)]]
    });
    assert!(run.output.len() > 64 * 1024, "Frame: {}", run.output.len());
    assert!(run.output.matches('x').count() > 64 * 1024, "Body cut off");
    assert!(!run.output.contains("frame exceeds limit"));
    assert!(run.output.contains("\"stopReason\":\"stop\""));
}
#[test]
#[cfg(feature = "real-pi")]
fn pi_executes_an_edit_the_model_asked_for() {
    let run = run(
        "edit",
        &["read", "edit", "write"],
        Some(RiskClass::R1),
        &["read", "edit", "write"],
        |work| {
            std::fs::create_dir_all(work.join("src")).expect("src");
            std::fs::write(work.join("src/lib.rs"), "pub fn one() -> u8 { 1 }\n").expect("file");
            let input = json!({
                "path": "src/lib.rs",
                "edits": [{ "oldText": "pub fn one() -> u8 { 1 }", "newText": "pub fn one() -> u8 { 2 }" }]
            });
            vec![
                vec![tool_call("call-1", "edit", input)],
                vec![text_frame("ok")],
            ]
        },
    );
    let edited = std::fs::read_to_string(run.work.join("src/lib.rs")).expect("File present");
    assert_eq!(edited, "pub fn one() -> u8 { 2 }\n", "Correction: {edited}");
    assert!(!run.output.contains("gate_denied"));
    assert!(run.seen.lock().expect("Session log").len() > 1);
}
#[test]
#[cfg(feature = "real-pi")]
fn a_non_authorized_decision_writes_nothing() {
    let run = run(
        "edit-denied",
        &["read", "edit", "write"],
        Some(RiskClass::R5),
        &["read", "edit", "write"],
        |work| {
            std::fs::create_dir_all(work.join("src")).expect("src");
            std::fs::write(work.join("src/lib.rs"), "pub fn one() -> u8 { 1 }\n").expect("file");
            let input = json!({
                "path": "src/lib.rs",
                "edits": [{ "oldText": "pub fn one() -> u8 { 1 }", "newText": "pub fn one() -> u8 { 2 }" }]
            });
            vec![
                vec![tool_call("call-1", "edit", input)],
                vec![text_frame("ok")],
            ]
        },
    );
    let untouched = std::fs::read_to_string(run.work.join("src/lib.rs")).expect("File present");
    assert_eq!(
        untouched, "pub fn one() -> u8 { 1 }\n",
        "The refusal does not write."
    );
    assert!(run.output.contains("gate_denied"), "{}", run.output);
}
