use std::collections::BTreeMap;
use std::path::PathBuf;

use stellwerk_core::contract::{Event, EventRisk, EventSource};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::events::{event_id, replay_bundle, ReplayError};
use stellwerk_task::receipt::{self, ReceiptBundle};

fn scratch_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sw-replay-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(future)
}

fn event(id: &str, event_type: &str, payload: &[(&str, &str)]) -> Event {
    let mut map = BTreeMap::new();
    for (key, value) in payload {
        map.insert((*key).to_owned(), (*value).to_owned());
    }
    Event {
        id: id.to_owned(),
        source: EventSource::System,
        event_type: event_type.to_owned(),
        actor: "module".to_owned(),
        workspace: Some("/tmp/work".to_owned()),
        risk: EventRisk::NotApplicable,
        payload: map,
        ts: "2026-12-09T00:00:00Z".to_owned(),
    }
}

fn checkpoint() -> Event {
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    event(
        &event_id("task-1", 0, stellwerk_task::runner::POLICY_CHECKPOINT_EVENT),
        stellwerk_task::runner::POLICY_CHECKPOINT_EVENT,
        &[
            ("task_id", "task-1"),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &manifest.version.to_string()),
            ("policy_digest", &manifest.digest),
        ],
    )
}

fn call(seq: u64) -> Event {
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    event(
        &event_id("task-1", seq, "run.call"),
        "run.call",
        &[
            ("task_id", "task-1"),
            ("tool", "read"),
            ("module", "fs"),
            ("status", "succeeded"),
            ("interactive", "false"),
            ("output_sha256", "abc"),
            ("receipt_version", "stellwerk.receipt.v2"),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &manifest.version.to_string()),
            ("policy_digest", &manifest.digest),
            ("rule_id", "r0-allow"),
            ("reason_code", "read_only_local"),
        ],
    )
}

fn real_bundle(name: &str) -> ReceiptBundle {
    let dir = scratch_dir(name);
    let db = dir.join("receipts.db");
    let out = dir.join("bundle.json");
    let store = SqliteStore::open(&db).expect("open store");
    block_on(async {
        store.append(checkpoint()).await.expect("checkpoint");
        store.append(call(0)).await.expect("call 0");
        store.append(call(1)).await.expect("call 1");
        receipt::write_anchor(&store, "task-1")
            .await
            .expect("anchor");
    });
    drop(store);
    block_on(receipt::export_path(&db, "task-1", &out)).expect("export");
    serde_json::from_slice(&std::fs::read(&out).expect("read bundle")).expect("parse bundle")
}

fn ids(events: &[Event]) -> Vec<String> {
    events.iter().map(|event| event.id.clone()).collect()
}

#[test]
fn event_id_is_stable_across_processes() {
    let expected = event_id("task-1", 7, "run.call");
    let output = std::process::Command::new(std::env::current_exe().expect("current exe"))
        .env("REPLAY_ID_CHILD", "1")
        .args(["--exact", "event_id_child_process", "--nocapture"])
        .output()
        .expect("spawn child");
    assert!(
        output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let child = stdout
        .lines()
        .find_map(|line| line.strip_prefix("ID="))
        .unwrap_or_else(|| panic!("no ID= line in child stdout: {stdout}"));
    assert_eq!(child, expected);
}

#[test]
fn event_id_child_process() {
    if std::env::var("REPLAY_ID_CHILD").is_err() {
        return;
    }
    println!("ID={}", event_id("task-1", 7, "run.call"));
}

#[test]
fn replay_matches_exported_bundle_tail_and_ids() {
    let bundle = real_bundle("roundtrip");
    let source = bundle.clone();
    let report = replay_bundle(&bundle).expect("replay");
    assert_eq!(report.receipt_count, 2);
    assert_eq!(ids(&report.events), ids(&bundle.events));
    let manifest_tail = bundle
        .manifest
        .as_ref()
        .expect("manifest")
        .chain_tail
        .clone();
    assert_eq!(report.chain_tail, manifest_tail);
    let anchor = bundle
        .events
        .iter()
        .find(|event| event.event_type == "run.chain")
        .expect("anchor");
    assert_eq!(Some(&report.chain_tail), anchor.payload.get("chain_tail"));
    assert_eq!(bundle, source);
}

#[test]
fn swapped_call_order_diverges_at_the_first_call() {
    let mut bundle = real_bundle("swapped");
    let calls: Vec<usize> = bundle
        .events
        .iter()
        .enumerate()
        .filter(|(_, event)| event.event_type == "run.call")
        .map(|(index, _)| index)
        .collect();
    let (first, second) = (calls[0], calls[1]);
    bundle.events.swap(first, second);
    match replay_bundle(&bundle).expect_err("swapped order must diverge") {
        ReplayError::Diverged { index, .. } => assert_eq!(index, first),
        other => panic!("expected Diverged, got {other:?}"),
    }
}

#[test]
fn tampered_payload_diverges() {
    let mut bundle = real_bundle("tampered");
    let call = bundle
        .events
        .iter_mut()
        .find(|event| event.event_type == "run.call")
        .expect("call");
    call.payload.insert("tool".to_owned(), "write".to_owned());
    assert!(matches!(
        replay_bundle(&bundle),
        Err(ReplayError::Diverged { .. })
    ));
}

#[test]
fn unknown_event_kind_is_rejected_before_success() {
    let mut bundle = real_bundle("unknown");
    let call = bundle
        .events
        .iter_mut()
        .find(|event| event.event_type == "run.call")
        .expect("call");
    call.event_type = "run.telemetry".to_owned();
    match replay_bundle(&bundle).expect_err("unknown kind must not succeed") {
        ReplayError::Unknown { kind, .. } => assert_eq!(kind, "run.telemetry"),
        other => panic!("expected Unknown, got {other:?}"),
    }
}
