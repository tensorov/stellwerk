//! GREEN M4/packet-04: `watch <id>` It prints events, not "not implemented".
//!
//! Three cases should be distinguished by code and stdout: A with events, B without
//! End-to-end acceptance, not 1 — 6th law `no events for <id>`(code 0 +), not 1 — 6th law
//! (code 1, as `get`). Without the third scenario, half the package would be proven.
//!
//! Runs the REAL binary, not `cli::run`The script writes to real stdout and
//! it sends the code externally, but tests need both code and text separately. `STELLWERK_DB` —
//! The existing mechanism for selecting the database (`cli::db_path`), a new variable does not start.
//! The import is done through the public API of the kernel, not `#[path]`: he would have a second copy.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use stellwerk_core::contract::{Event, EventRisk, EventSource, RiskClass};
use stellwerk_store::{EventStore, SqliteStore};

/// The code and both lines are separate: the package differentiates cases where it goes to stdout.
struct Ran {
    code: i32,
    out: String,
    err: String,
}

/// Each test has its own database: parallel CLI runs should not split the file and catch
/// `SQLITE_BUSY` (for rusqlite `busy_timeout = 0`).
struct Sandbox {
    db: PathBuf,
    task_file: PathBuf,
}

impl Sandbox {
    fn new(tag: &str) -> Self {
        let stem = format!("sw-watch-{tag}-{}", std::process::id());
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
            .expect("The stellwerk-task binary must start.");
        Ran {
            code: out
                .status
                .code()
                .expect("The process must finish with code."),
            out: String::from_utf8_lossy(&out.stdout).into_owned(),
            err: String::from_utf8_lossy(&out.stderr).into_owned(),
        }
    }

    /// Create a task through `apply` — the same way as a human creates it.
    fn apply(&self, id: &str) {
        let body = format!(
            "[task]\n\
             id = \"{id}\"\n\
             goal = \"Check the printing of events.\"\n\
             workspace_ref = \"ws-watch\"\n\
             model_ref = \"m-default\"\n\
             packet = \"M4/packet-04\"\n\
             profile = \"pi\"\n\
             limits = {{ max_files = 3, max_diff_lines = 50, timeout_seconds = 60,\n\
             max_retries = 1, context_budget_tokens = 1000, data_class = \"internal\" }}\n"
        );
        fs::write(&self.task_file, body).expect("The task file must be written.");
        let ran = self.run(&["apply", "--file", &self.task_file.to_string_lossy()]);
        assert_eq!(ran.code, 0, "apply must exit with 0; stderr: {}", ran.err);
    }
}

/// `payload["task_id"]` Mandatory: `append` It moves it into a column, without it.
/// The event will not be included in any task's sample.
fn event(id: &str, task_id: &str, event_type: &str, ts: &str) -> Event {
    let mut payload = BTreeMap::new();
    payload.insert("task_id".to_owned(), task_id.to_owned());
    Event {
        id: id.to_owned(),
        source: EventSource::System,
        event_type: event_type.to_owned(),
        actor: "m-default".to_owned(),
        workspace: Some("ws-watch".to_owned()),
        risk: EventRisk::Classified(RiskClass::R1),
        payload,
        ts: ts.to_owned(),
    }
}

/// Expected string `<timestamp> <kind> <short description>`No separate field
/// "Description" is `Event` taken literally. `actor`The expected string is
/// built from the same fields as the CLI reads, so it catches discrepancies
/// in format, not by blindly replicating the implementation.
fn line_of(event: &Event) -> String {
    format!("{} {} {}", event.ts, event.event_type, event.actor)
}

#[tokio::test]
async fn watch_existing_task_with_events_prints_one_line_per_event() {
    let sandbox = Sandbox::new("with-events");
    let id = "t-watch-with-events";
    sandbox.apply(id);

    let store = SqliteStore::open(&sandbox.db).expect("The database must open.");
    for (n, (kind, ts)) in [
        ("run.start", "2026-09-29T10:00:00Z"),
        ("run.step", "2026-09-29T10:00:01Z"),
        ("run.end", "2026-09-29T10:00:02Z"),
    ]
    .into_iter()
    .enumerate()
    {
        store
            .append(event(&format!("e-{n}"), id, kind, ts))
            .await
            .expect("The event is written.");
    }
    // The order is taken off the very first trait: the package requires printing "in the order that
    // the trait returns", and the only correct order example is `list_by_task`.
    let expected: Vec<String> = store
        .list_by_task(id)
        .await
        .expect("Selection must be readable.")
        .iter()
        .map(line_of)
        .collect();
    assert_eq!(
        expected.len(),
        3,
        "In the selection, there must be three events, otherwise the test proves less."
    );
    drop(store);

    let ran = sandbox.run(&["watch", id]);
    let lines: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_eq!(ran.code, 0, "watch must exit 0; stderr: {}", ran.err);
    assert_eq!(
        ran.out.lines().collect::<Vec<_>>(),
        lines,
        "By event on the line in the order of the trait; received: {:?}",
        ran.out
    );
}

/// A task without events is a fact, not an error. Code 1 here would be "no events" as
/// distinct from "no task" (rule 6) and would look like a failure on a newly created task.
/// An absent task is code 1, as in
#[tokio::test]
async fn watch_existing_task_without_events_succeeds_with_notice() {
    let sandbox = Sandbox::new("no-events");
    let id = "t-watch-no-events";
    sandbox.apply(id);

    let ran = sandbox.run(&["watch", id]);
    assert_eq!(
        ran.code, 0,
        "watch tasks without events must exit 0, not 1; stdout: {:?}, stderr: {}",
        ran.out, ran.err
    );
    assert_eq!(
        ran.out,
        format!("no events for {id}\n"),
        "On stdout, exactly `no events for <id>`; received: {:?}",
        ran.out
    );
    assert_eq!(
        ran.err, "",
        "A case must not be an error: stderr must be empty"
    );
}

/// , and code must distinguish itself from previous cases: otherwise, two states are indistinguishable. `get`The key difference between the package: "no tasks" (1) versus "task is present, events are absent" (0).
/// There is no reason for a package to have a "no reason" case.
#[tokio::test]
async fn watch_missing_task_fails_like_get() {
    let sandbox = Sandbox::new("missing");
    let existing_empty = "t-watch-existing-empty";
    sandbox.apply(existing_empty);

    let got = sandbox.run(&["watch", "t-watch-absent"]);
    let get = sandbox.run(&["get", "t-watch-absent"]);
    let empty = sandbox.run(&["watch", existing_empty]);

    assert_eq!(got.code, 1, "watch an absent task must return 1");
    assert_eq!(
        got.code, get.code,
        "watch and get must answer the same way to an absent task"
    );
    assert!(got.err.contains("not found"), "No `not found`: {}", got.err);
    assert_eq!(
        got.out, "",
        "There is no task - empty stdout: {:?}",
        got.out
    );
    // The main difference between the package: "no tasks" (1) versus "task is present, events are absent" (0).
    assert_ne!(
        got.code, empty.code,
        "A task and events absence should be distinguished by codes."
    );
    assert_ne!(
        got.out, empty.out,
        "A task and events absence should be distinguished by stdout."
    );
}
