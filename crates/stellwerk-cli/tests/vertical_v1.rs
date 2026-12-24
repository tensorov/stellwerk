#![cfg(feature = "real-pi")]
//! V1/v01: End-to-end proof of host-executed edit.
//!
//! The success built from Pi's answer does not distinguish the execution on the host from the execution inside the extension. Therefore, it checks the entire chain: Pi asks.
//! The check is performed on the entire chain: Pi asks. `edit` gate
//! authorizes the call with digest → host modifies the file in workspace → digest after writing
//! matches with authorized → candidate contains this file with the same digest.
//! Pi is real (1.0.2), backend is scriptified: Pi was hidden behind a fixture replacement.
//! That is the path that is proven.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::json;
use stellwerk_cli::build_runner::{run_build, BuildRun, CandidateFile};
use stellwerk_cli::plan::BuildRequest;
use stellwerk_gateway::gate::ContentDigest;
use stellwerk_task::m5::gate_channel::GateAnswer;
use stellwerk_task::m5::model_transport::{
    BackendError, Frame, ModelBackend, TurnMessage, TurnRequest,
};

const BEFORE: &str = "pub fn one() -> u8 { 1 }\n";
const AFTER: &str = "pub fn one() -> u8 { 2 }\n";

/// The scripted run of the model: one `edit` with a real path and correction, then
/// terminal output. An empty queue — "agent completed" rather than "run denied".
struct Scripted(Mutex<VecDeque<Vec<Frame>>>);

impl ModelBackend for Scripted {
    fn turn(&self, _messages: &[TurnMessage]) -> Result<Vec<Frame>, BackendError> {
        let mut queue = self.0.lock().expect("Queue");
        Ok(queue.pop_front().unwrap_or_else(|| {
            vec![Frame::Text {
                text: "Ready".to_string(),
            }]
        }))
    }

    // Build proposes read/edit/write: the scenario accepts the step along with a set and
    // requires that `edit` is actually offered, not assumed.
    fn turn_request(&self, request: &TurnRequest) -> Result<Vec<Frame>, BackendError> {
        let tools = request.tools.as_ref().expect("Tool set declared.");
        assert!(
            tools.iter().any(|tool| tool.name == "edit"),
            "Edit must be proposed with a model. {:?}",
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>()
        );
        self.turn(&request.messages)
    }
}

fn request() -> BuildRequest {
    BuildRequest {
        goal: "Replace one by two.".to_string(),
        allowed_changes: vec!["src/lib.rs".to_string()],
        acceptance: vec!["Test passes".to_string()],
        checks: vec!["cargo test".to_string()],
    }
}

fn pi() -> PathBuf {
    let home = std::env::var_os("HOME").expect("HOME is set");
    let launcher = std::env::var_os("PI_BIN").map_or_else(
        || PathBuf::from(home).join(".pi/agent/bin/pi"),
        PathBuf::from,
    );
    assert!(launcher.is_file(), "No {}Set PI_BIN", launcher.display());
    launcher
}

fn extension() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../stellwerk-task/pi/stellwerk_transport.ts")
}

fn scratch(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sw-v01-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("The directory is being scanned.");
    root
}

fn repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".git")).expect(".git");
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    std::fs::create_dir_all(repo.join("src")).expect("src");
    std::fs::write(repo.join("src/lib.rs"), BEFORE).expect("lib.rs");
    repo
}

/// Pi requests the real Pi. `edit`; The check runs on the actual bytes of the workspace and candidate, not on the agent's response.
/// The check is conducted on the actual bytes of the workspace and candidate, not on the agent's response.
/// The record made within the extension would leave the file unchanged, but with evidence.
/// There would be no host execution.
#[test]
fn host_executed_edit_end_to_end() {
    let root = scratch("build");
    let repo = repo(&root);
    let call = Frame::ToolCall {
        id: "call-1".to_string(),
        name: "edit".to_string(),
        input: json!({
            "path": "src/lib.rs",
            "edits": [{ "oldText": BEFORE, "newText": AFTER }],
        }),
    };
    let backend = Scripted(Mutex::new(VecDeque::from([vec![call]])));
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

    let authorized = ContentDigest::of(AFTER.as_bytes());
    let scope = format!("src/lib.rs#sha256:{}", authorized.as_hex());
    assert!(
        outcome.gate.iter().any(|answer| matches!(
            answer,
            GateAnswer::Authorized { tool, scope: got } if tool == "edit" && *got == scope
        )),
        "The gate must authorize the edit with digest: `gate=`{:?} requests={} turns={} output={}",
        outcome.gate,
        outcome.gate_requests,
        outcome.model_turns,
        outcome.output
    );
    assert!(
        outcome.gate_requests > 0,
        "The call must reach the gate: `gate=`{:?} requests={} turns={} output={}",
        outcome.gate,
        outcome.gate_requests,
        outcome.model_turns,
        outcome.output
    );

    let work = root.join("work");
    let written = std::fs::read(work.join("src/lib.rs")).expect("File after recording");
    assert_eq!(
        written,
        AFTER.as_bytes(),
        "The file was modified by the host"
    );
    assert_eq!(
        ContentDigest::of(&written).as_hex(),
        authorized.as_hex(),
        "The digest after recording equals the authorized one"
    );
    assert!(
        outcome.candidate.contains(&CandidateFile {
            path: "src/lib.rs".to_string(),
            digest: authorized.as_hex().to_string(),
        }),
        "The candidate contains a modified file with authorized digest: `evidence=` {:?}",
        outcome.candidate
    );
}
