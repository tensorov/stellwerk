//! The M5/packet-23 specification for. `approval.rs`.
//!
//! The file answers to an observed fact, not an expected one: the file was measured.
//! A zero timeout (77 mutants = 38 caught + 37 missed + 0 timeout + 2 unviable), because there is no loop or retry in the module, so it doesn't hang.
//! unviable), because there is no loop or retry in the module, so it doesn't hang. `await`, because there is no loop or retry in the module, so it doesn't hang.
//! in it there is nothing to hang on. Of the 37 missed, 30 are in the Hinchan block.
//! (`rfc3339_utc`The window is closed, and the guard is closed.
//! `risk_label`The window is closed. `request`, `sha256_hex`, `unix_secs` The guard is closed.
//! `inbox_dir`Only these seven tests are closed.
//!
//! None of the tests here wait or run the loop: all functions in the module are synchronous.
//! The time is verified **by splitting** the provided line against the marks taken before and after the call — not formatting test code, because the format is the tested code.
//! in seconds epoch. The reverse side:
//! The time is verified **by splitting** the provided line against the marks taken before and after the call — not formatting test code, because the format is the tested code.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use stellwerk_core::contract::{
    DataClass, EventSource, RiskClass, TaskLimits, TaskSpec, TaskStatus,
};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{EventStore, SqliteStore, TaskStore};
use stellwerk_task::approval::{
    inbox_dir, list_requests, park, request, resolve, ApprovalState, Decision, ResolveError,
    RESOLVED_EVENT,
};

/// Seconds since epoch. The `unix_secs` field must fall within the interval
/// between two ticks for the window check to be accurate.
fn now() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("hours cannot exceed 1970.")
            .as_secs(),
    )
    .expect("Epoch fits in i64.")
}

/// `YYYY-MM-DDTHH:MM:SSZ` in seconds epoch. The reverse side:
/// `civil_from_days` The time is verified **by splitting** the provided line against the marks taken before and after the call — not formatting test code, because the format is the tested code. `days_from_civil` Calculates days from year, and she — year.
/// The total error requires corrections in both.
fn epoch_of(s: &str) -> i64 {
    assert_eq!(
        s.len(),
        20,
        "RFC 3339 UTC — exactly 20 characters, not `{s}`"
    );
    let (date, time) = s.split_at(10);
    let y: i64 = date[..4].parse().expect("year");
    let m: i64 = date[5..7].parse().expect("month");
    let d: i64 = date[8..10].parse().expect("day");
    let hh: i64 = time[1..3].parse().expect("hour");
    let mm: i64 = time[4..6].parse().expect("minute");
    let ss: i64 = time[7..9].parse().expect("second");
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    days * 86_400 + hh * 3_600 + mm * 60 + ss
}

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellwerk-packet-23-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch must be creatable");
    dir
}

/// Risk label on the wire is the class name, not `Debug`-form or empty string.
/// Both mutations `risk_label -> String` (`String::new()` and `"xyzzy".into()`) fail here;
/// `tests/inbox.rs` checks only the presence of the `risk` field.
#[test]
fn parked_risk_is_the_class_name_on_the_wire() {
    let inbox = scratch("risk");
    for (run, risk, want) in [
        ("run-r0", ToolRisk::Classified(RiskClass::R0), "R0"),
        ("run-r5", ToolRisk::Classified(RiskClass::R5), "R5"),
        ("run-unk", ToolRisk::Unclassified, "unclassified"),
    ] {
        let req = request(run, "t-risk", "shell", risk);
        park(&req, &inbox).expect("park must succeed");
        let raw = std::fs::read_to_string(inbox.join(format!("{run}.json"))).expect("must read");
        let v: serde_json::Value = serde_json::from_str(&raw).expect("must parse");
        assert_eq!(v["risk"], serde_json::json!(want), "risk mark for `{run}`");
    }
}

/// The response time is "now + seconds", not "now + hours" and not "now".
/// "now". `* -> +` and `* -> /` into a separate column, and `request` and `unix_secs -> -1` Here.
/// Comparison mismatch: compare marks before and after the call, not "today".
#[test]
fn expires_at_is_now_plus_the_window_in_seconds() {
    let before = now();
    let narrow = request("run-w", "t-w", "shell", ToolRisk::Classified(RiskClass::R4));
    let wide = request("run-w", "t-w", "shell", ToolRisk::Classified(RiskClass::R3));
    let after = now();

    assert_eq!(narrow.window_hours, 4, "R4 — window 4 hours");
    assert_eq!(wide.window_hours, 24, "not R4 — window 24 hours");
    for (req, secs) in [(&narrow, 14_400_i64), (&wide, 86_400)] {
        let got = epoch_of(&req.expires_at);
        assert!(
            (before + secs..=after + secs).contains(&got),
            "`{got}` is `{}`, and window {secs}The end-to-end acceptance should be a SHA256 hash of an empty string.{before}, {after}A non-empty value is not an error and should be accepted.{}, {}]",
            req.expires_at,
            before + secs,
            after + secs
        );
    }
}

/// Empty body digest: constant sha2::Sha256 from `b""`, known independently.
/// from the key. `tests/inbox.rs` compares field length, not value.
#[test]
fn empty_args_digest_is_the_sha256_of_an_empty_body() {
    let req = request("run-d", "t-d", "shell", ToolRisk::Classified(RiskClass::R0));
    assert_eq!(
        req.empty_args_digest, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "The digest of an empty body must be a SHA256 hash of an empty string."
    );
}

/// A non-empty value must be accepted as is. The mutation `guard -> true` converts any non-empty path into.
/// A non-empty path is converted into. `EmptyInboxEnv`; it's not visible because it's only tested for an empty path. `tests/inbox.rs` The path is taken from tempdir.
/// The gate is open, and the check is pending.
/// The value is passed as a parameter: the global environment test does not touch the global environment, so
/// there are no inter-test runs in the same binary.
#[test]
fn non_empty_inbox_env_is_taken_verbatim() {
    let inbox = scratch("verbatim");
    let raw = inbox.to_str().expect("tempdir path must be UTF-8");
    let outcome = inbox_dir(Some(raw));
    assert_eq!(
        outcome.expect("A non-empty value is not an error and should be accepted."),
        inbox,
    );
}

fn risk() -> ToolRisk {
    ToolRisk::Classified(RiskClass::R3)
}

fn spec(id: &str) -> TaskSpec {
    TaskSpec {
        id: id.to_owned(),
        goal: "approval list and resolve".to_owned(),
        workspace_ref: "ws-c01".to_owned(),
        model_ref: "m-local".to_owned(),
        packet: "C-01".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 2,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "cargo test -p stellwerk-task --test approval".to_owned(),
    }
}

fn memory() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).expect("store must open")
}

async fn awaiting(store: &SqliteStore, id: &str) {
    store.create(spec(id)).await.expect("create must succeed");
    store
        .update_status(id, TaskStatus::AwaitingHumanValidation)
        .await
        .expect("status must be writable");
}

async fn resolutions(
    store: &SqliteStore,
    task_id: &str,
    run_id: &str,
) -> Vec<stellwerk_core::contract::Event> {
    let id = format!("approval-resolved:{run_id}");
    store
        .list_by_task(task_id)
        .await
        .expect("events must be readable")
        .into_iter()
        .filter(|event| event.id == id)
        .collect()
}

#[tokio::test]
async fn allow_marks_human_validated_and_appends_one_event() {
    let store = memory();
    let inbox = scratch("c01-allow");
    awaiting(&store, "t-allow").await;
    let hash = park(&request("run-allow", "t-allow", "shell", risk()), &inbox).expect("park");
    let row = inbox.join("run-allow.json");
    let before = std::fs::read(&row).expect("row must be readable");
    let entry = resolve(&store, &inbox, &hash, Decision::Allow)
        .await
        .expect("allow must succeed");
    assert_eq!(entry.state, ApprovalState::Allowed);
    assert_eq!(
        store.status_of("t-allow").await.expect("status"),
        Some(TaskStatus::HumanValidated)
    );
    assert_eq!(
        std::fs::read(&row).expect("row must still be readable"),
        before
    );
    let events = resolutions(&store, "t-allow", "run-allow").await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_type, RESOLVED_EVENT);
    assert_eq!(
        events[0].payload.get("decision").map(String::as_str),
        Some("allow")
    );
    assert_eq!(events[0].source, EventSource::Manual);
}

#[tokio::test]
async fn deny_marks_failed_and_never_cancelled() {
    let store = memory();
    let inbox = scratch("c01-deny");
    awaiting(&store, "t-deny").await;
    let hash = park(&request("run-deny", "t-deny", "shell", risk()), &inbox).expect("park");
    let entry = resolve(&store, &inbox, &hash, Decision::Deny)
        .await
        .expect("deny must succeed");
    assert_eq!(entry.state, ApprovalState::Denied);
    assert_eq!(
        store.status_of("t-deny").await.expect("status"),
        Some(TaskStatus::Failed)
    );
    let events = resolutions(&store, "t-deny", "run-deny").await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].payload.get("decision").map(String::as_str),
        Some("deny")
    );
}

#[tokio::test]
async fn repeating_the_same_decision_is_idempotent() {
    let store = memory();
    let inbox = scratch("c01-duplicate");
    awaiting(&store, "t-dup").await;
    let hash = park(&request("run-dup", "t-dup", "shell", risk()), &inbox).expect("park");
    resolve(&store, &inbox, &hash, Decision::Deny)
        .await
        .expect("first deny");
    let second = resolve(&store, &inbox, &hash, Decision::Deny)
        .await
        .expect("repeat is success");
    assert_eq!(second.state, ApprovalState::Denied);
    assert_eq!(resolutions(&store, "t-dup", "run-dup").await.len(), 1);
}

#[tokio::test]
async fn conflicting_decision_is_already_resolved_and_changes_nothing() {
    let store = memory();
    let inbox = scratch("c01-conflict");
    awaiting(&store, "t-conf").await;
    let hash = park(&request("run-conf", "t-conf", "shell", risk()), &inbox).expect("park");
    resolve(&store, &inbox, &hash, Decision::Allow)
        .await
        .expect("allow");
    let outcome = resolve(&store, &inbox, &hash, Decision::Deny).await;
    assert!(matches!(outcome, Err(ResolveError::AlreadyResolved { .. })));
    assert_eq!(
        store.status_of("t-conf").await.expect("status"),
        Some(TaskStatus::HumanValidated)
    );
    assert_eq!(resolutions(&store, "t-conf", "run-conf").await.len(), 1);
}

#[tokio::test]
async fn list_shows_pending_and_allowed_distinctly() {
    let store = memory();
    let inbox = scratch("c01-list");
    awaiting(&store, "t-a").await;
    awaiting(&store, "t-b").await;
    let allowed = park(&request("run-a", "t-a", "shell", risk()), &inbox).expect("park a");
    park(&request("run-b", "t-b", "shell", risk()), &inbox).expect("park b");
    resolve(&store, &inbox, &allowed, Decision::Allow)
        .await
        .expect("allow a");
    let entries = list_requests(&store, &inbox)
        .await
        .expect("list must succeed");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].run_id, "run-a");
    assert_eq!(entries[0].state, ApprovalState::Allowed);
    assert_eq!(entries[1].run_id, "run-b");
    assert_eq!(entries[1].state, ApprovalState::Pending);
    assert_ne!(entries[0].state.label(), entries[1].state.label());
}

#[tokio::test]
async fn unknown_hash_is_not_found_and_leaves_state_untouched() {
    let store = memory();
    let inbox = scratch("c01-missing");
    awaiting(&store, "t-miss").await;
    park(&request("run-miss", "t-miss", "shell", risk()), &inbox).expect("park");
    let outcome = resolve(&store, &inbox, "0000", Decision::Allow).await;
    assert!(matches!(outcome, Err(ResolveError::NotFound(_))));
    assert_eq!(
        store.status_of("t-miss").await.expect("status"),
        Some(TaskStatus::AwaitingHumanValidation)
    );
    assert!(resolutions(&store, "t-miss", "run-miss").await.is_empty());
}

#[tokio::test]
async fn non_awaiting_task_is_not_advanced_and_appends_nothing() {
    let store = memory();
    let inbox = scratch("c01-stale");
    store.create(spec("t-stale")).await.expect("create");
    let hash = park(&request("run-stale", "t-stale", "shell", risk()), &inbox).expect("park");
    let outcome = resolve(&store, &inbox, &hash, Decision::Allow).await;
    assert!(matches!(
        outcome,
        Err(ResolveError::NotAwaiting(Some(TaskStatus::Draft)))
    ));
    assert_eq!(
        store.status_of("t-stale").await.expect("status"),
        Some(TaskStatus::Draft)
    );
    assert!(resolutions(&store, "t-stale", "run-stale").await.is_empty());
}

#[tokio::test]
async fn cli_lists_pending_then_allows_by_hash() {
    let dir = scratch("c01-cli");
    let db = dir.join("store.db");
    let inbox = dir.join("inbox");
    let store = SqliteStore::open(&db).expect("store must open");
    awaiting(&store, "t-cli").await;
    let hash = park(&request("run-cli", "t-cli", "shell", risk()), &inbox).expect("park");
    let bin = env!("CARGO_BIN_EXE_stellwerk-task");
    let run = |args: &[&str]| {
        std::process::Command::new(bin)
            .args(args)
            .env("STELLWERK_DB", &db)
            .env("STELLWERK_INBOX", &inbox)
            .output()
            .expect("cli must run")
    };
    let listed = run(&["approve", "list"]);
    assert!(listed.status.success());
    let text = String::from_utf8_lossy(&listed.stdout);
    for needle in [
        "run=run-cli",
        "task=t-cli",
        &format!("hash={hash}"),
        "state=pending",
    ] {
        assert!(text.contains(needle), "list without `{needle}`: {text}");
    }
    let allowed = run(&["approve", "allow", &hash]);
    assert!(allowed.status.success());
    assert_eq!(
        String::from_utf8_lossy(&allowed.stdout),
        format!("allow {hash}\n")
    );
    let after = run(&["approve", "list"]);
    assert!(String::from_utf8_lossy(&after.stdout).contains("state=allowed"));
}
