//! V1/v02: A forbidden call must leave the named refusal, not an empty one.
//!
//! A refusal recorded as "nothing happened" is indistinguishable from a run without a candidate.
//! There were no solutions. Therefore, three facts are checked simultaneously: verdict, absence of a start, and the stream where the named refusal is recorded. `Deny`,
//! The counter of starts is separate from the fact of recording: "worker not called" would have passed without a event, and the absence of an event is indistinguishable from a forgotten recording.
//! `status`, `reason` and `actor=policy`.

use std::cell::Cell;
#[cfg(feature = "real-pi")]
use std::collections::VecDeque;
use std::future::{ready, Future};
use std::path::Path;
#[cfg(feature = "real-pi")]
use std::path::PathBuf;
use std::pin::Pin;
#[cfg(feature = "real-pi")]
use std::sync::Mutex;

#[cfg(feature = "real-pi")]
use serde_json::json;
#[cfg(feature = "real-pi")]
use stellwerk_cli::build_runner::{run_build, BuildRun};
#[cfg(feature = "real-pi")]
use stellwerk_cli::plan::BuildRequest;
use stellwerk_core::contract::{
    DataClass, EventRisk, ModelBinding, PolicyLevel, RetentionClass, RiskClass,
};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore};
#[cfg(feature = "real-pi")]
use stellwerk_task::m5::gate_channel::GateAnswer;
#[cfg(feature = "real-pi")]
use stellwerk_task::m5::model_transport::{
    BackendError, Frame, ModelBackend, TurnMessage, TurnRequest,
};
use stellwerk_task::runner::{
    run_once, Call, CallAttempt, CallVerdict, ExecOutcome, RiskRegistry, Worker, WorkerError,
};

const R5: ToolRisk = ToolRisk::Classified(RiskClass::R5);

/// The counter of starts is separate from the fact of recording: "worker not called" would have passed without a event, and the absence of an event is indistinguishable from a forgotten recording.
/// The counter of starts is separate from the fact of recording: "worker not called" would have passed without a event, and the absence of an event is indistinguishable from a forgotten recording.
struct FakeWorker {
    launches: Cell<usize>,
    registry: TestRegistry,
}

impl FakeWorker {
    fn new() -> Self {
        Self {
            launches: Cell::new(0),
            registry: TestRegistry,
        }
    }
}

/// The trusted registry: `r5` is classified here, not by the agent itself. The agent is not authorized to
/// call a forbidden tool safely.
struct TestRegistry;

impl RiskRegistry for TestRegistry {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
        match (tool, module) {
            ("r5", "fs") => Ok(R5),
            _ => Err(PermissionError::TableIncomplete {
                risk: RiskClass::R0,
            }),
        }
    }
}

type Exec<'a> = Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + 'a>>;

impl Worker for FakeWorker {
    fn exec(&self, _workspace_ref: &str, _call: &Call) -> Exec<'_> {
        self.launches.set(self.launches.get() + 1);
        Box::pin(ready(Ok(ExecOutcome {
            output: String::new(),
        })))
    }

    fn spawned(&self) -> usize {
        self.launches.get()
    }

    fn registry(&self) -> &dyn RiskRegistry {
        &self.registry
    }
}

/// Binding, which allows any data type: otherwise, a refusal based on data would mask a risk-based refusal.
/// Binding, which allows any data type: otherwise, a refusal based on data would mask a risk-based refusal.
fn binding() -> ModelBinding {
    ModelBinding {
        id: "b".into(),
        provider: "neuraldeep".into(),
        model_id: "m".into(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 200_000,
        max_output: 8_000,
        budget_tokens_per_task: 43_000,
    }
}

fn refused_attempt() -> CallAttempt {
    CallAttempt {
        task_id: "t-v02".into(),
        call: Call {
            tool: "r5".into(),
            module: "fs".into(),
            risk: R5,
            data: DataClass::Public,
            model: binding(),
            interactive: true,
        },
        caller: PolicyLevel::L5Owner,
        workspace_ref: "ws-stellwerk".into(),
    }
}

fn store() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).expect("Open.")
}

fn text_of(event: &stellwerk_core::contract::Event) -> String {
    event
        .payload
        .values()
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Refusal — not "nothing happened": worker is not harmed, but the trace must be named.
/// States and cause. An empty stream would make a denial indistinguishable from a run without.
/// solutions, and `Succeeded` — from a successful call. The flow carries one receipt call
/// plus an additional quarantine record, not two similar receipts.
#[tokio::test]
async fn a_refused_call_spawns_nothing_and_leaves_a_named_refusal() {
    let store = store();
    let worker = FakeWorker::new();
    let attempt = refused_attempt();

    let got = run_once(&attempt, &worker, &store).await.expect("Refusal.");
    let CallVerdict::Deny { reason } = &got else {
        panic!("Expected Denial, not Allow. {got:?}");
    };
    // The empty reason would have passed. `contains("")`: The refusal without a reason would not be investigated.
    assert!(
        !reason.trim().is_empty(),
        "The refused call must name the reason."
    );
    assert_eq!(
        worker.spawned(),
        0,
        "A forbidden call does not start the worker."
    );

    let seen = store.list_by_task("t-v02").await.expect("Sampling.");
    let mut calls = seen.iter().filter(|e| e.event_type == "run.call");
    let receipt = calls.next().expect("Call receipt.");
    assert!(
        calls.next().is_none(),
        "The call receipt is exactly one: {seen:?}"
    );
    let quarantined = seen
        .iter()
        .filter(|e| e.event_type == "run.quarantine")
        .count();
    assert_eq!(quarantined, 1, "quarantine — a separate entry: {seen:?}");
    assert_eq!(receipt.event_type, "run.call", "it is a call receipt check");
    assert_eq!(
        receipt.actor, "policy",
        "the decision was made by the policy"
    );
    assert_eq!(
        receipt.payload.get("status").map(String::as_str),
        Some("Denied"),
        "the state is named, not left empty: {receipt:?}"
    );
    assert_eq!(
        receipt.payload.get("reason").map(String::as_str),
        Some(reason.as_str()),
        "the reason is spelled out in the receipt:"
    );
    assert_eq!(
        receipt.risk,
        EventRisk::Classified(RiskClass::R5),
        "risk of refusal — that which decided the policy"
    );
    assert!(
        !text_of(receipt).contains("Succeeded") && !text_of(receipt).contains("Allow"),
        "refusal is not recorded as a permission: {receipt:?}"
    );
}

#[cfg(feature = "real-pi")]
/// The scripted step of the model. The queue is empty — the run refusal is not a refusal: the agent could have finished.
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
        let tools = request.tools.as_ref().expect("Tool set declared.");
        assert!(
            !tools.iter().any(|tool| tool.name == "bash"),
            "bash is retained, but not offered as a model: {:?}",
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>()
        );
        self.turn(&request.messages)
    }
}

#[cfg(feature = "real-pi")]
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
fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sw-v02-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("The directory is being scanned.");
    root
}

#[cfg(feature = "real-pi")]
fn repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".git")).expect(".git");
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    std::fs::create_dir_all(repo.join("src")).expect("src");
    std::fs::write(repo.join("src/lib.rs"), "pub fn one() -> u8 { 1 }\n").expect("lib.rs");
    repo
}

/// Build for real Pi: model asks for `bash`, policy keeps it as R5. If
/// request reaches gate, refusal must be named, candidate must be empty. If hook
/// does not trigger, run must not appear as completed without a decision.
#[cfg(feature = "real-pi")]
#[test]
fn a_forbidden_build_call_is_denied_and_leaves_no_candidate() {
    let root = scratch("build");
    let repo = repo(&root);
    let call = Frame::ToolCall {
        id: "call-1".to_string(),
        name: "bash".to_string(),
        input: json!({ "command": "echo pwn" }),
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
        outcome.gate.iter().any(|answer| matches!(
            answer,
            GateAnswer::Deny { tool, reason } if tool == "bash" && reason.contains("R5")
        )),
        "the gate must name the refusal bash: gate={:?} requests={} turns={} candidate={:?} output={}",
        outcome.gate,
        outcome.gate_requests,
        outcome.model_turns,
        outcome.candidate,
        outcome.output
    );
    assert!(
        outcome.gate_requests > 0,
        "The call must reach the gate: `gate=`{:?} requests={} turns={} candidate={:?} output={}",
        outcome.gate,
        outcome.gate_requests,
        outcome.model_turns,
        outcome.candidate,
        outcome.output
    );
    assert!(
        !outcome
            .gate
            .iter()
            .any(|answer| matches!(answer, GateAnswer::Allow { .. })),
        "the gate did not grant bash: gate={:?}",
        outcome.gate
    );
    assert!(
        !outcome.output.contains("Succeeded"),
        "The refusal is not recorded as a success. {}",
        outcome.output
    );
    assert!(
        outcome.candidate.is_empty(),
        "A forbidden call does not leave a candidate. {:?}",
        outcome.candidate
    );
}
