//! End-to-end task cancellation and journal output through the real binary.
//!
//! `cancel` records the distinct user-cancellation status `Rejected` and appends
//! a journal event. `logs` prints the detailed journal while `watch` prints the
//! compact stream; absent task, empty journal, and terminal-state conflict stay
//! distinguishable by exit code and stream.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use stellwerk_core::contract::TaskStatus;
use stellwerk_store::{EventStore, SqliteStore, TaskStore};

struct Sandbox {
    db: PathBuf,
    task_file: PathBuf,
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let stem = format!("sw-cancel-{tag}-{}", std::process::id());
        Self {
            db: std::env::temp_dir().join(format!("{stem}.db")),
            task_file: std::env::temp_dir().join(format!("{stem}.toml")),
        }
    }

    fn run(&self, args: &[&str]) -> Ran {
        let out = Command::new(env!("CARGO_BIN_EXE_stellwerk-task"))
            .args(["task"])
            .args(args)
            .env("STELLWERK_DB", &self.db)
            .output()
            .expect("task binary must start");
        Ran {
            code: out.status.code().expect("process must have a code"),
            out: String::from_utf8_lossy(&out.stdout).into_owned(),
            err: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    fn apply(&self, id: &str) {
        let body = format!(
            "[task]\n\
             id = \"{id}\"\n\
             goal = \"Inspect cancel and logs.\"\n\
             workspace_ref = \"ws-cancel\"\n\
             model_ref = \"m-default\"\n\
             packet = \"N2\"\n\
             profile = \"pi\"\n\
             limits = {{ max_files = 3, max_diff_lines = 50, timeout_seconds = 60,\n\
             max_retries = 1, context_budget_tokens = 1000, data_class = \"internal\" }}\n"
        );
        fs::write(&self.task_file, body).expect("task file must be written");
        let ran = self.run(&["apply", "--file", &self.task_file.to_string_lossy()]);
        assert_eq!(ran.code, 0, "apply must succeed: {}", ran.err);
    }
}

#[tokio::test]
async fn cancel_marks_rejected_appends_journal_and_is_not_repeatable() {
    let sandbox = Sandbox::new("cancel");
    let id = "t-cancel-user";
    sandbox.apply(id);

    let first = sandbox.run(&["cancel", id]);
    assert_eq!(first.code, 0, "cancel must succeed: {}", first.err);
    assert_eq!(first.out, format!("cancelled {id}\n"));
    assert_eq!(first.err, "");

    let store = SqliteStore::open(&sandbox.db).expect("store opens");
    assert_eq!(
        store.status_of(id).await.expect("status readable"),
        Some(TaskStatus::Rejected)
    );
    let events = store.list_by_task(id).await.expect("events readable");
    let cancelled = events
        .iter()
        .find(|event| event.event_type == "task.rejected")
        .expect("cancel must append a task.rejected event");
    assert_eq!(cancelled.actor, "user");
    assert_eq!(
        cancelled.payload.get("status").map(String::as_str),
        Some("Rejected")
    );
    drop(store);

    let second = sandbox.run(&["cancel", id]);
    assert_eq!(second.code, 1, "terminal task cannot be cancelled again");
    assert_eq!(second.out, "");
    assert!(
        second.err.contains("illegal transition"),
        "repeat cancellation must name the illegal transition: {}",
        second.err
    );

    let _ = fs::remove_file(&sandbox.db);
    let _ = fs::remove_file(&sandbox.task_file);
}

#[test]
fn cancel_missing_task_is_not_found() {
    let sandbox = Sandbox::new("missing");
    let ran = sandbox.run(&["cancel", "t-does-not-exist"]);
    assert_eq!(ran.code, 1);
    assert_eq!(ran.out, "");
    assert!(ran.err.contains("not found"), "stderr: {}", ran.err);
    let _ = fs::remove_file(&sandbox.db);
}

#[test]
fn logs_prints_journal_payload_and_cancel_event() {
    let sandbox = Sandbox::new("logs");
    let id = "t-logs-user";
    sandbox.apply(id);
    let cancelled = sandbox.run(&["cancel", id]);
    assert_eq!(cancelled.code, 0, "cancel must succeed: {}", cancelled.err);

    let logs = sandbox.run(&["logs", id]);
    assert_eq!(logs.code, 0, "logs must exit 0: {}", logs.err);
    assert_eq!(logs.err, "");
    let lines: Vec<&str> = logs.out.lines().collect();
    assert_eq!(lines.len(), 1, "one journal event expected: {:?}", logs.out);
    assert!(lines[0].contains("task.rejected"), "line: {}", lines[0]);
    assert!(
        lines[0].contains("status=\"Rejected\""),
        "line: {}",
        lines[0]
    );
    assert!(
        lines[0].contains("previous_status=\"Draft\""),
        "line: {}",
        lines[0]
    );

    let _ = fs::remove_file(&sandbox.db);
    let _ = fs::remove_file(&sandbox.task_file);
}

#[test]
fn logs_missing_task_fails_and_empty_journal_is_a_fact() {
    let sandbox = Sandbox::new("empty");
    let present = "t-logs-empty";
    sandbox.apply(present);

    let missing = sandbox.run(&["logs", "t-logs-absent"]);
    assert_eq!(missing.code, 1);
    assert_eq!(missing.out, "");
    assert!(missing.err.contains("not found"), "stderr: {}", missing.err);

    let empty = sandbox.run(&["logs", present]);
    assert_eq!(
        empty.code, 0,
        "empty journal is not an error: {}",
        empty.err
    );
    assert_eq!(empty.err, "");
    assert_eq!(empty.out, format!("no events for {present}\n"));

    let _ = fs::remove_file(&sandbox.db);
    let _ = fs::remove_file(&sandbox.task_file);
}
