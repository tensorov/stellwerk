//! CLI-module. Implementation in packet-04.

use std::io::Write;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use stellwerk_core::contract::{Event, EventRisk, EventSource, TaskStatus};
use stellwerk_store::{EventStore, SqliteStore, StoreError, TaskStore};

use crate::approval::Decision;
use crate::taskfile::TaskFile;

// ═══════════════════════════════════════════════════════════════════════════
// CLI structure
// ═══════════════════════════════════════════════════════════════════════════

/// Stellwerk task orchestrator
#[derive(Debug, Parser)]
pub struct Cli {
    #[command(subcommand)]
    pub task: TopLevelCommands,
}

/// Task operations
#[derive(Debug, Subcommand)]
pub enum TaskCommands {
    /// Apply a task specification from a TOML file
    Apply {
        /// Path to the TOML task file
        #[arg(long)]
        file: String,
    },
    /// Read task specification and status
    Get {
        /// Task identifier
        id: String,
    },
    /// Stream task events
    Watch {
        /// Task identifier
        id: String,
    },
    /// Cancel a task as the user (terminal status Rejected)
    Cancel {
        /// Task identifier
        id: String,
    },
    /// Show run journal
    Logs {
        /// Task identifier
        id: String,
    },
}

/// Top-level command: `stellwerk task <action>`
#[derive(Debug, Subcommand)]
pub enum TopLevelCommands {
    /// Task operations
    Task {
        #[command(subcommand)]
        cmd: TaskCommands,
    },
    /// Approval operations
    Approve {
        #[command(subcommand)]
        cmd: ApproveCommands,
    },
}

/// Approval commands: list questions, or allow/deny one by its request hash.
#[derive(Debug, Clone, Subcommand)]
pub enum ApproveCommands {
    /// List approval questions and their state
    List,
    /// Allow the question with this request hash
    Allow {
        /// Request hash printed by `approve list`
        request: String,
    },
    /// Deny the question with this request hash
    Deny {
        /// Request hash printed by `approve list`
        request: String,
    },
}

/// Subcommand arguments `tui`: one positional path to the task-file.
///
/// The command format is declared here, in the task CLI module: the binary itself
/// `stellewerk` inserts it as its own `Commands`, and renders it
/// `crates/stellwerk-cli/src/tui.rs`One argument — therefore `Args`, not
/// separate `Subcommand`-enum: subcommand without nested subcommands.
#[derive(Debug, Clone, clap::Args)]
pub struct TuiArgs {
    /// Path to the task.toml file
    pub path: PathBuf,
}

// ═══════════════════════════════════════════════════════════════════════════
// Public API (packet-04)
// ═══════════════════════════════════════════════════════════════════════════

/// Entry point for CLI execution.
///
/// Returns:
/// - 0 on success
/// - 1 on execution error
/// - 2 on argument parse error
pub fn run(cli: Cli) -> i32 {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let rc = run_with(cli, &mut out, &mut err);
    // `std::process::exit` Does not destroy buffers: without resetting, the last line is lost.
    let _ = (out.flush(), err.flush());
    rc
}

fn run_with(cli: Cli, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let cmd = match cli.task {
        TopLevelCommands::Task { cmd } => cmd,
        TopLevelCommands::Approve { cmd } => return run_approve(cmd, out, err),
    };
    let store = match SqliteStore::open(&db_path(std::env::var("STELLWERK_DB").ok())) {
        Ok(s) => s,
        Err(e) => return fail(err, &format!("error: {e}")),
    };
    // One-way bridge: inside `.await` Only future storage stores, none at all
    // `MutexGuard` — You cannot keep it through await.
    let rt = match tokio::runtime::Builder::new_current_thread().build() {
        Ok(rt) => rt,
        Err(e) => return fail(err, &format!("error: runtime: {e}")),
    };
    rt.block_on(async move {
        match cmd {
            TaskCommands::Apply { file } => {
                let spec = match TaskFile::load(Path::new(&file)).and_then(TaskFile::into_spec) {
                    Ok(spec) => spec,
                    Err(e) => return fail(err, &format!("error: task file: {e}")),
                };
                match store.create(spec).await {
                    Ok(saved) => {
                        emit(out, &format!("applied {}", saved.id));
                        0
                    }
                    Err(StoreError::Conflict(msg)) => fail(err, &format!("error: conflict: {msg}")),
                    Err(e) => fail(err, &format!("error: store: {e}")),
                }
            }
            TaskCommands::Get { id } => match store.get(&id).await {
                Ok(None) => fail(err, &format!("error: not found: {id}")),
                Ok(Some(spec)) => {
                    emit(out, &format!("id: {}", spec.id));
                    emit(out, &format!("goal: {}", spec.goal));
                    emit(out, &format!("workspace_ref: {}", spec.workspace_ref));
                    0
                }
                Err(e) => fail(err, &format!("error: store: {e}")),
            },
            // The existence of the task is queried by the SAME selection as `get`:
            // `list_by_task` if a non-existent task returned an empty vector, and
            // «no tasks» would become indistinguishable from «a task exists, no events» —
            // exactly that mixture which is prohibited by law 6.
            TaskCommands::Watch { id } => match store.get(&id).await {
                Ok(None) => fail(err, &format!("error: not found: {id}")),
                Ok(Some(_)) => watch_events(&store, &id, out, err).await,
                Err(e) => fail(err, &format!("error: store: {e}")),
            },
            TaskCommands::Cancel { id } => cancel_task(&store, &id, out, err).await,
            TaskCommands::Logs { id } => match store.get(&id).await {
                Ok(None) => fail(err, &format!("error: not found: {id}")),
                Ok(Some(_)) => log_events(&store, &id, out, err).await,
                Err(e) => fail(err, &format!("error: store: {e}")),
            },
        }
    })
}

/// Public bridge for the main `stellwerk` binary's `approve` command.
pub fn run_approve_command(cmd: ApproveCommands) -> i32 {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    let rc = run_approve(cmd, &mut out, &mut err);
    let _ = (out.flush(), err.flush());
    rc
}

/// Approval branch: own store and runtime, unchanged for the existing `task` commands.
fn run_approve(cmd: ApproveCommands, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let store = match SqliteStore::open(&db_path(std::env::var("STELLWERK_DB").ok())) {
        Ok(s) => s,
        Err(e) => return fail(err, &format!("error: {e}")),
    };
    let inbox_env = std::env::var(crate::approval::INBOX_ENV).ok();
    let inbox = match crate::approval::inbox_dir(inbox_env.as_deref()) {
        Ok(path) => path,
        Err(e) => return fail(err, &format!("error: {e}")),
    };
    let rt = match tokio::runtime::Builder::new_current_thread().build() {
        Ok(rt) => rt,
        Err(e) => return fail(err, &format!("error: runtime: {e}")),
    };
    rt.block_on(async move {
        match cmd {
            ApproveCommands::List => match crate::approval::list_requests(&store, &inbox).await {
                Ok(entries) => {
                    for entry in &entries {
                        emit(
                            out,
                            &format!(
                                "run={} task={} hash={} deadline={} state={}",
                                entry.run_id,
                                entry.task_id,
                                entry.request_hash,
                                entry.expires_at,
                                entry.state.label()
                            ),
                        );
                    }
                    0
                }
                Err(e) => fail(err, &format!("error: {e}")),
            },
            ApproveCommands::Allow { request } => {
                resolve_approval(&store, &inbox, &request, Decision::Allow, out, err).await
            }
            ApproveCommands::Deny { request } => {
                resolve_approval(&store, &inbox, &request, Decision::Deny, out, err).await
            }
        }
    })
}

async fn resolve_approval(
    store: &SqliteStore,
    inbox: &Path,
    request: &str,
    decision: Decision,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    match crate::approval::resolve(store, inbox, request, decision).await {
        Ok(entry) => {
            emit(out, &format!("{} {}", decision.label(), entry.request_hash));
            0
        }
        Err(e) => fail(err, &format!("error: {e}")),
    }
}

/// Cancel a task as the user. The transition is conditional, so a concurrent
/// writer cannot be silently overwritten, and the terminal state is `Rejected`
/// rather than operator cancellation (`Cancelled`).
async fn cancel_task(
    store: &SqliteStore,
    id: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let workspace = match store.get(id).await {
        Ok(None) => return fail(err, &format!("error: not found: {id}")),
        Ok(Some(spec)) => spec.workspace_ref,
        Err(e) => return fail(err, &format!("error: store: {e}")),
    };
    let current = match store.status_of(id).await {
        Ok(None) => return fail(err, &format!("error: not found: {id}")),
        Ok(Some(status)) => status,
        Err(e) => return fail(err, &format!("error: store: {e}")),
    };
    if !current.can_transition_to(TaskStatus::Rejected) {
        return fail(
            err,
            &format!("error: illegal transition {current:?} -> Rejected"),
        );
    }
    match store
        .compare_and_set_status(id, current, TaskStatus::Rejected)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return fail(
                err,
                &format!("error: state conflict: expected {current:?}, refused to set Rejected"),
            )
        }
        Err(e) => return fail(err, &format!("error: store: {e}")),
    }

    let mut payload = std::collections::BTreeMap::new();
    payload.insert("task_id".to_owned(), id.to_owned());
    payload.insert("status".to_owned(), "Rejected".to_owned());
    payload.insert("previous_status".to_owned(), format!("{current:?}"));
    let event = Event {
        id: format!("{id}-task-rejected"),
        source: EventSource::Manual,
        event_type: "task.rejected".to_owned(),
        actor: "user".to_owned(),
        workspace: Some(workspace),
        risk: EventRisk::NotApplicable,
        payload,
        ts: crate::events::now_rfc3339(),
    };
    if let Err(e) = store.append(event).await {
        return fail(
            err,
            &format!("error: task status is Rejected but journal event failed: {e}"),
        );
    }
    emit(out, &format!("cancelled {id}"));
    0
}

/// Detailed journal view: compact watch fields followed by sorted payload
/// `key=json_value` pairs. Values are JSON-encoded so spaces and newlines in
/// payload data cannot forge an extra log line.
async fn log_events(
    store: &SqliteStore,
    id: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    match store.list_by_task(id).await {
        Ok(events) if events.is_empty() => {
            emit(out, &format!("no events for {id}"));
            0
        }
        Ok(events) => {
            for event in &events {
                emit(out, &log_line(event));
            }
            0
        }
        Err(e) => fail(err, &format!("error: store: {e}")),
    }
}

fn log_line(event: &Event) -> String {
    let mut line = event_line(event);
    for (key, value) in &event.payload {
        let encoded = serde_json::to_string(value).unwrap_or_else(|_| format!("{value:?}"));
        line.push(' ');
        line.push_str(key);
        line.push('=');
        line.push_str(&encoded);
    }
    line
}

/// Printing the stream of events of the task. The order — that which gave the trait, nothing
/// sorted and not caught up: the second order would mean the second truth about
/// journal.
async fn watch_events(
    store: &SqliteStore,
    id: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    match store.list_by_task(id).await {
        // Absence of events for an EXISTING task — a fact, not an error: code 0 and
        // line on stdout. Code 1 here would not place 'no events' in the same row as
        // 'no task' and would look like a flaw on the just-created task.
        Ok(events) if events.is_empty() => {
            emit(out, &format!("no events for {id}"));
            0
        }
        Ok(events) => {
            for event in &events {
                emit(out, &event_line(event));
            }
            0
        }
        Err(e) => fail(err, &format!("error: store: {e}")),
    }
}

/// Event line: `<timestamp> <kind> Short description`.
///
/// No separate field «description» `Event` no, you cannot invent content
/// (packet, subpoint 2): brief description — this `actor`,
/// «who performed the action», taken `payload` not suitable - it is empty at the event without
/// content, and a line with a trailing space would be indistinguishable from an event,
/// which has no description at all.
fn event_line(event: &Event) -> String {
    format!("{} {} {}", event.ts, event.event_type, event.actor)
}

fn emit(w: &mut dyn Write, line: &str) {
    let _ = writeln!(w, "{line}");
}

fn fail(err: &mut dyn Write, message: &str) -> i32 {
    emit(err, message);
    1
}

/// Absence `STELLWERK_DB` and its failure - different states: absence gives
/// temporary base (1.1), failure must fall when opened.
fn db_path(env_value: Option<String>) -> PathBuf {
    match env_value {
        Some(p) => PathBuf::from(p),
        None => std::env::temp_dir().join("stellwerk-task.db"),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Tests
// ═══════════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cli_parse_apply() {
        let cli = Cli::try_parse_from(["stellwerk", "task", "apply", "--file", "t.toml"])
            .expect("apply should parse");
        let TopLevelCommands::Task { cmd } = cli.task else {
            unreachable!()
        };
        let file = match cmd {
            TaskCommands::Apply { file } => file,
            _ => panic!("expected Apply"),
        };
        assert_eq!(file, "t.toml");
    }

    #[test]
    fn cli_parse_get() {
        let cli =
            Cli::try_parse_from(["stellwerk", "task", "get", "t-1"]).expect("get should parse");
        let TopLevelCommands::Task { cmd } = cli.task else {
            unreachable!()
        };
        let id = match cmd {
            TaskCommands::Get { id } => id,
            _ => panic!("expected Get"),
        };
        assert_eq!(id, "t-1");
    }

    #[test]
    fn cli_parse_watch() {
        let cli =
            Cli::try_parse_from(["stellwerk", "task", "watch", "t-1"]).expect("watch should parse");
        let TopLevelCommands::Task { cmd } = cli.task else {
            unreachable!()
        };
        let id = match cmd {
            TaskCommands::Watch { id } => id,
            _ => panic!("expected Watch"),
        };
        assert_eq!(id, "t-1");
    }

    #[test]
    fn cli_parse_cancel() {
        let cli = Cli::try_parse_from(["stellwerk", "task", "cancel", "t-1"])
            .expect("cancel should parse");
        let TopLevelCommands::Task { cmd } = cli.task else {
            unreachable!()
        };
        let id = match cmd {
            TaskCommands::Cancel { id } => id,
            _ => panic!("expected Cancel"),
        };
        assert_eq!(id, "t-1");
    }

    #[test]
    fn cli_parse_logs() {
        let cli =
            Cli::try_parse_from(["stellwerk", "task", "logs", "t-1"]).expect("logs should parse");
        let TopLevelCommands::Task { cmd } = cli.task else {
            unreachable!()
        };
        let id = match cmd {
            TaskCommands::Logs { id } => id,
            _ => panic!("expected Logs"),
        };
        assert_eq!(id, "t-1");
    }

    #[test]
    fn cli_parse_nonsense() {
        let result = Cli::try_parse_from(["stellwerk", "task", "nonsense"]);
        assert!(result.is_err(), "unknown subcommand should fail");
    }

    #[test]
    fn cli_parse_get_no_id() {
        let result = Cli::try_parse_from(["stellwerk", "task", "get"]);
        assert!(result.is_err(), "get without ID should fail");
    }

    #[test]
    fn cli_run_returns_1() {
        let _guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let cli = Cli::try_parse_from(["stellwerk", "task", "get", "t-1"]).unwrap();
        let rc = run(cli);
        // `t-1` is not created by any test, so the initial is predetermined, and
        // the test is independent of the remnants in the general temporary base. Need 1, not 0:
        // otherwise an error in id is indistinguishable from found task.
        assert_eq!(
            rc, 1,
            "get of a nonexistent task must return 1 (packet-04, item 3)"
        );
    }

    // Default base — file in temp_dir, and it is ONE per entire module: tests take
    // loc, otherwise parallel writers catch SQLITE_BUSY (rusqlite busy_timeout = 0).
    static DB_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn unique_id(tag: &str) -> String {
        format!("t-cli-{tag}-{}", std::process::id())
    }

    fn write_task_file(tag: &str, id: &str) -> PathBuf {
        let body = format!(
            "[task]\n\
             id = \"{id}\"\n\
             goal = \"Check dispatch CLI\"\n\
             workspace_ref = \"ws-cli\"\n\
             model_ref = \"m-default\"\n\
             packet = \"M2/packet-04\"\n\
             profile = \"pi\"\n\
             limits = {{ max_files = 3, max_diff_lines = 50, timeout_seconds = 60,\n\
             max_retries = 1, context_budget_tokens = 1000, data_class = \"internal\" }}\n"
        );
        let path = std::env::temp_dir().join(format!("sw-{tag}-{}.toml", std::process::id()));
        fs::write(&path, body).expect("task file must be writable");
        path
    }

    fn run_capture(args: &[&str]) -> (i32, String, String) {
        let mut argv = vec!["stellwerk", "task"];
        argv.extend_from_slice(args);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let parsed = Cli::try_parse_from(argv).expect("command must parse");
        let rc = run_with(parsed, &mut out, &mut err);
        let text = |b: Vec<u8>| String::from_utf8_lossy(&b).into();
        (rc, text(out), text(err))
    }

    #[test]
    fn cli_apply_creates_task_and_reports_conflict() {
        let _guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let id = unique_id("apply");
        let first = write_task_file("apply-1", &id);
        let second = write_task_file("apply-2", &id);
        let (rc, out, err) = run_capture(&["apply", "--file", &first.to_string_lossy()]);
        assert_eq!(rc, 0, "apply must exit 0; stderr: {err}");
        assert_eq!(
            out,
            format!("applied {id}\n"),
            "missing `applied <id>`: {out}"
        );
        let (rc, out, err) = run_capture(&["apply", "--file", &second.to_string_lossy()]);
        let _ = (fs::remove_file(&first), fs::remove_file(&second));
        assert_eq!(rc, 1, "apply with a duplicate id must return 1 (item 2)");
        assert_eq!(out, "", "a conflict must not print to stdout");
        assert!(
            err.contains("conflict"),
            "missing `conflict` in stderr: {err}"
        );
    }

    #[test]
    fn cli_get_prints_spec_and_reports_absence() {
        let _guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let id = unique_id("get");
        let path = write_task_file("get", &id);
        let (rc, _, err) = run_capture(&["apply", "--file", &path.to_string_lossy()]);
        assert_eq!(rc, 0, "apply before get must succeed; stderr: {err}");
        let (rc, out, err) = run_capture(&["get", &id]);
        let (gone, _, gone_err) = run_capture(&["get", &unique_id("absent")]);
        let _ = fs::remove_file(&path);
        assert_eq!(rc, 0, "get of an existing task must return 0; {err}");
        assert!(out.contains(&format!("id: {id}")), "missing id: {out}");
        assert!(
            out.contains("goal: Check dispatch CLI"),
            "missing goal: {out}"
        );
        assert!(
            out.contains("workspace_ref: ws-cli"),
            "missing workspace_ref: {out}"
        );
        assert_eq!(gone, 1, "get of a nonexistent task must return 1");
        assert!(
            gone_err.contains("not found"),
            "missing `not found`: {gone_err}"
        );
    }

    #[test]
    fn cli_cancel_and_logs_report_missing_task() {
        let _guard = DB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for command in ["cancel", "logs"] {
            let (rc, out, err) = run_capture(&[command, &unique_id("missing")]);
            assert_eq!(rc, 1, "{command} must return 1 for a missing task");
            assert_eq!(out, "", "{command} must not print to stdout");
            assert!(
                err.contains("not found"),
                "{command}: missing `not found`: {err}"
            );
        }
    }

    #[test]
    fn cli_db_path_prefers_env_over_temp_dir() {
        let over = PathBuf::from("/tmp/stellwerk-override.db");
        assert_eq!(db_path(Some(over.display().to_string())), over);
        assert_eq!(
            db_path(None),
            std::env::temp_dir().join("stellwerk-task.db")
        );
    }
}
