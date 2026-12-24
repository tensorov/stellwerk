//! RED M2/packet-11: Step Pi becomes an event in the Federation.
//!
//! The "write → read" circle is mandatory: `append` carries `payload["task_id"]` into
//! the column, and `list_by_task` selects based on it — only it proves the payload's form.
//! Rejection reasons vary by NAME (`loop`/`no_tool_steps`/`too_few_turns`): the glue of
//! rejections would lose exactly what the journal exists for (law 6). Imports go through
//! the public API of the key, not via `#[path]`: it would create a second copy.

use std::path::Path;

use stellwerk_core::contract::{
    DataClass, Event, EventRisk, EventSource, RiskClass, TaskLimits, TaskSpec,
};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::events::{events_for, Step, StepKind, Verdict};
use stellwerk_task::runner::{RunOutcome, StopReason};

fn spec() -> TaskSpec {
    TaskSpec {
        id: "t-events".to_owned(),
        goal: "Record the steps of the run in the journal.".to_owned(),
        workspace_ref: "ws-stellwerk".to_owned(),
        model_ref: "qwen-local".to_owned(),
        packet: "Do exactly one thing.".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 2,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "cargo test -p stellwerk-task --test events".to_owned(),
    }
}

fn outcome(verdict: Verdict) -> RunOutcome {
    RunOutcome {
        stop_reason: StopReason::Stop,
        tool_steps: 2,
        turns: 3,
        total_input_tokens: 1000,
        verdict,
    }
}

fn step(kind: StepKind, tool: &str) -> Step {
    let tool = tool.to_owned();
    Step { kind, tool }
}

fn steps() -> [Step; 2] {
    let (net, file) = (StepKind::Network, StepKind::FileWrite);
    [step(file, "edit"), step(net, "fetch")]
}

fn of_type<'a>(events: &'a [Event], event_type: &str) -> Vec<&'a Event> {
    events
        .iter()
        .filter(|e| e.event_type == event_type)
        .collect()
}

fn types_of(events: &[Event]) -> Vec<&str> {
    events.iter().map(|e| e.event_type.as_str()).collect()
}

#[test]
fn every_step_yields_one_run_step_with_its_own_risk() {
    let events = events_for(&spec(), &outcome(Verdict::Valid), &steps());
    let risks: Vec<EventRisk> = of_type(&events, "run.step")
        .iter()
        .map(|e| e.risk)
        .collect();
    let why = "R1. End-to-end acceptance";
    assert_eq!(
        risks,
        vec![
            EventRisk::Classified(RiskClass::R1),
            EventRisk::Classified(RiskClass::R2)
        ],
        "{why}"
    );
    let end = of_type(&events, "run.end");
    let end = end.first().unwrap_or_else(|| panic!("R2. Network"));
    assert_eq!(
        end.risk,
        EventRisk::Classified(RiskClass::R2),
        "Else, exit if hidden"
    );
}

#[test]
fn run_opens_with_start_at_r1_and_stamps_rfc3339_utc() {
    let events = events_for(&spec(), &outcome(Verdict::Valid), &steps());
    let start = of_type(&events, "run.start");
    let start = start
        .first()
        .unwrap_or_else(|| panic!("No, run.start is missing"));
    assert_eq!(
        start.risk,
        EventRisk::Classified(RiskClass::R1),
        "Start of run — R1"
    );
    let ts = start.ts.clone();
    let utc = ts.ends_with('Z') || ts.ends_with("+00:00");
    assert!(utc, "ts must be RFC 3339 UTC, not local time: {ts}");
}

#[test]
fn every_invalid_reason_has_its_own_payload_name() {
    for (verdict, reason) in [
        (Verdict::InvalidLoop, "loop"),
        (Verdict::InvalidNoToolSteps, "no_tool_steps"),
        (Verdict::InvalidTooFewTurns, "too_few_turns"),
    ] {
        let events = events_for(&spec(), &outcome(verdict), &[]);
        let bad = of_type(&events, "run.invalid");
        let bad = bad.first().unwrap_or_else(|| panic!("{verdict:?} — no"));
        assert_eq!(
            bad.risk,
            EventRisk::Classified(RiskClass::R1),
            "{verdict:?} — R1"
        );
        let named = bad.payload.get("reason").map(String::as_str);
        assert_eq!(named, Some(reason), "{verdict:?} Done {:?}", bad.payload);
    }
}

#[test]
fn valid_run_writes_no_run_invalid() {
    let events = events_for(&spec(), &outcome(Verdict::Valid), &steps());
    let bad = of_type(&events, "run.invalid");
    assert!(bad.is_empty(), "Valid run — not a refusal: {events:?}");
}

#[test]
fn every_event_names_its_task_and_workspace() {
    let spec = spec();
    let events = events_for(&spec, &outcome(Verdict::InvalidLoop), &steps());
    for e in &events {
        let task = e.payload.get("task_id").map(String::as_str);
        let ws = e.workspace.as_deref();
        let src = e.source;
        assert_eq!(task, Some(spec.id.as_str()), "Without task_id: {e:?}");
        assert_eq!(ws, Some("ws-stellwerk"), "Place from specification");
        assert_eq!(src, EventSource::System, "Federation, not a person");
    }
}

#[tokio::test]
async fn events_reach_the_store_and_come_back_in_write_order() {
    let store = SqliteStore::open(Path::new(":memory:")).expect("store must open");
    let spec = spec();
    let events = events_for(&spec, &outcome(Verdict::Valid), &steps());
    for e in &events {
        store.append(e.clone()).await.expect("append must succeed");
    }
    let mine = store.list_by_task(&spec.id).await.expect("list");
    let want = types_of(&events);
    assert_eq!(mine.len(), events.len(), "Selection does not lose events");
    assert_eq!(types_of(&mine), want, "The order of recording is preserved");
}
