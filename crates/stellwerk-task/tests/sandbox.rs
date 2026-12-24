//! N1-04: `RunRequest` The real sandbox, not a broken one.`m5::sandbox_bwrap`This sandbox rejects the run before the process starts.
//! `ShellSandbox`The window is too small: otherwise, the refusal would be for the window, not the path or history.
//!
//! Previous version used a fake sandbox via environment variable and checked
//! the second type, which `prepare` guaranteed would fail: `scripts/worker/sandbox.sh`
//! has no argv and prints nothing, while `parse_root` returns `None`. The fake mask
//! hid this defect. Here there is no environment variable, no script — just the real
//! type field and its real refusals.

use std::path::{Path, PathBuf};
use std::time::Duration;

use stellwerk_core::contract::{DataClass, ModelBinding, RetentionClass, TaskLimits, TaskSpec};
use stellwerk_task::m5::sandbox_bwrap::{Sandbox, SandboxError};
use stellwerk_task::runner::RunRequest;

/// The program run: it doesn't go beyond its path.
const WINDOW: Duration = Duration::from_secs(60);
const BUDGET: Duration = Duration::from_secs(30);
/// The program run: it doesn't go beyond its path. `spawn` The temporary fixture directory: name by tag and pid, it doesn't get cluttered.
const TRUE: &str = "/bin/true";

/// The temporary fixture directory: name by tag and pid, it doesn't get cluttered. `Drop` — `temp` The temporary fixture directory: name by tag and pid, it doesn't get cluttered.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let named = format!("sw-n1-04-{tag}-{}", std::process::id());
        let dir = std::env::temp_dir().join(named);
        std::fs::create_dir_all(&dir).expect("The fixture directory has been created.");
        Self(dir)
    }

    fn root(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn spec() -> TaskSpec {
    TaskSpec {
        id: "n1-04".to_owned(),
        goal: "Migrate RunRequest to the real sandbox.".to_owned(),
        workspace_ref: "ws-stellwerk".to_owned(),
        model_ref: "n1-04".to_owned(),
        packet: "RunRequest carries `m5::sandbox_bwrap::Sandbox`.".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 0,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "cargo test -p stellwerk-task --test sandbox".to_owned(),
    }
}

fn binding() -> ModelBinding {
    ModelBinding {
        id: "n1-04".to_owned(),
        provider: "neuraldeep".to_owned(),
        model_id: "m".to_owned(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 200_000,
        max_output: 8_000,
        budget_tokens_per_task: 43_000,
    }
}

/// `RunRequest` Use a real sandbox under the fixture directory: directories are created.
/// The creator of the sandbox does not write anything.
fn request_at(root: &Path) -> RunRequest {
    let (work, tmp) = (root.join("work"), root.join("tmp"));
    std::fs::create_dir_all(&work).expect("A working copy is created.");
    std::fs::create_dir_all(&tmp).expect("A temporary directory is created.");
    RunRequest {
        spec: spec(),
        model: binding(),
        sandbox: Sandbox {
            work,
            tmp,
            read_only: Vec::new(),
            window: WINDOW,
        },
    }
}

/// The field carries a real sandbox: it collects, not calls a shell script. `bwrap`-command, not a shell script.
#[test]
fn run_request_carries_the_real_sandbox_that_builds_a_bwrap_command_inside_the_working_copy() {
    let scratch = Scratch::new("migrated");
    let request = request_at(scratch.root());

    assert_eq!(
        request.sandbox.work,
        scratch.root().join("work"),
        "The field `RunRequest` contains a working copy of the real sandbox.",
    );

    let built = request
        .sandbox
        .command(&request.sandbox.work, Path::new(TRUE), &[], BUDGET)
        .expect("The run is permitted.");
    assert_eq!(
        built.get_program().to_string_lossy(),
        "bwrap",
        "The command is `real bwrap`, not `RunRequest`. `sh scripts/worker/sandbox.sh`",
    );
}

/// Real refusal before the run: `..` It leads the path to the root of the working copy.
#[test]
fn run_request_sandbox_refuses_a_write_path_that_escapes_the_working_copy() {
    let scratch = Scratch::new("outside");
    let request = request_at(scratch.root());

    let escape = request.sandbox.work.join("../outside.txt");
    let refused = request
        .sandbox
        .command(&escape, Path::new(TRUE), &[], BUDGET)
        .expect_err("The path outside must be rejected before the run.");
    match refused {
        SandboxError::Outside { path, .. } => {
            assert_eq!(
                path,
                scratch.root().join("outside.txt"),
                "The normalized path is expected."
            );
        }
        other => panic!("Outside is expected, not a clone. {other:?}"),
    }
}

/// `.git` Inside is a clone, not a state export: refusal before the run.
#[test]
fn run_request_sandbox_refuses_a_working_copy_that_holds_history() {
    let scratch = Scratch::new("history");
    let request = request_at(scratch.root());
    std::fs::create_dir_all(request.sandbox.work.join(".git")).expect("A clone is created.");

    let refused = request
        .sandbox
        .command(&request.sandbox.work, Path::new(TRUE), &[], BUDGET)
        .expect_err("The history copy must be rejected before the run.");
    match refused {
        SandboxError::History { path } => assert!(path.ends_with(".git"), "{path:?}"),
        other => panic!("Expected History, not a broken one. {other:?}"),
    }
}
