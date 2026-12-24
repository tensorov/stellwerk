//! RED specification: event stream.
//!
//! Events are append-only, so the main property is not "can be written", but "can count the stream from the moment".
//! UI subscribes to the delta; `list_since` Error at the boundary (including the argument) breaks and outbox.
//! Time event with index: 100 events fit into 0..99 seconds. `ts` Write events in reverse order: the stream must be sorted by time.

use std::collections::BTreeMap;
use std::path::Path;

use stellwerk_core::contract::{Event, EventRisk, EventSource, RiskClass};
use stellwerk_store::{EventStore, SqliteStore};

fn store() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).expect("store must open")
}

/// Small helper to prevent the payload index from spreading.
fn ts(i: usize) -> String {
    format!("2026-09-27T00:{:02}:{:02}Z", i / 60, i % 60)
}

fn event(i: usize) -> Event {
    let mut payload = BTreeMap::new();
    payload.insert("n".to_owned(), i.to_string());
    Event {
        id: format!("evt-{i:04}"),
        source: EventSource::System,
        event_type: "run.step".to_owned(),
        actor: "worker-1".to_owned(),
        workspace: Some("ws-stellwerk".to_owned()),
        risk: EventRisk::Classified(RiskClass::R1),
        payload,
        ts: ts(i),
    }
}

#[tokio::test]
async fn append_100_then_list_since_50th_returns_50() {
    let store = store();
    for i in 0..100 {
        store.append(event(i)).await.expect("append must succeed");
    }

    let tail = store
        .list_since(&ts(50))
        .await
        .expect("list_since must succeed");

    assert_eq!(
        tail.len(),
        50,
        "From 50th to 99th inclusive — exactly 50 events."
    );
    assert_eq!(tail.first().unwrap().id, "evt-0050", "Boundary inclusive.");
    assert_eq!(tail.last().unwrap().id, "evt-0099");
}

#[tokio::test]
async fn list_since_returns_events_in_time_order() {
    let store = store();
    // Write events in reverse order: the stream must be sorted by time.
    for i in (0..10).rev() {
        store.append(event(i)).await.expect("append must succeed");
    }
    let all = store.list_since(&ts(0)).await.expect("list must succeed");
    let times: Vec<&str> = all.iter().map(|e| e.ts.as_str()).collect();
    let mut sorted = times.clone();
    sorted.sort_unstable();
    assert_eq!(times, sorted, "Stream must be ordered by ts.");
}

#[tokio::test]
async fn list_by_task_filters_and_keeps_others_out() {
    let store = store();
    let mut own = event(1);
    own.task_in_payload("t-1");
    let mut foreign = event(2);
    foreign.task_in_payload("t-2");
    store.append(own).await.expect("append own");
    store.append(foreign).await.expect("append foreign");

    let mine = store.list_by_task("t-1").await.expect("list must succeed");
    assert_eq!(
        mine.len(),
        1,
        "Events from other tasks must not be included in the sample."
    );
    assert_eq!(mine[0].id, "evt-0001");
}

#[tokio::test]
async fn append_preserves_payload() {
    let store = store();
    let original = event(7);
    store
        .append(original.clone())
        .await
        .expect("append must succeed");
    let all = store.list_since(&ts(0)).await.expect("list must succeed");
    assert_eq!(all[0], original, "Event must pass roundtrip without loss.");
}

/// Small helper to prevent the payload index from spreading.
trait TaskInPayload {
    fn task_in_payload(&mut self, task_id: &str);
}

impl TaskInPayload for Event {
    fn task_in_payload(&mut self, task_id: &str) {
        self.payload
            .insert("task_id".to_owned(), task_id.to_owned());
    }
}

/// End-to-end acceptance check `packet-09f`It goes through the real `SqliteStore`not through
/// `from_str`: `sqlite.rs:361-362` and `386-387` the serialization error into
/// `QueryReturnedNoRows`so the incompatibility looks like an empty collection, not an error.
/// The non-empty collection is checked for the assertion — there the failure would be caught.
#[tokio::test]
async fn classified_risk_keeps_legacy_bytes_and_unclassified_persists() {
    let store = store();

    let mut legacy = event(7);
    legacy.risk = EventRisk::Classified(RiskClass::R3);
    assert_eq!(
        serde_json::to_value(&legacy).expect("must serialize")["risk"],
        serde_json::json!("R3"),
        "Classified must be on the old line; otherwise, a database migration is needed.",
    );

    let mut unknown = event(8);
    unknown.risk = EventRisk::Unclassified;
    assert_eq!(
        serde_json::to_value(&unknown).expect("must serialize")["risk"],
        serde_json::json!("unclassified"),
        "Unknown risk must be visible on the wire by its state.",
    );

    store.append(legacy).await.expect("append legacy");
    store.append(unknown).await.expect("append unknown");

    let all = store.list_since(&ts(0)).await.expect("list must succeed");
    assert_eq!(
        all.len(),
        2,
        "An empty sample does not prove compatibility."
    );
    assert_eq!(all[0].risk, EventRisk::Classified(RiskClass::R3), "R3");
    assert_eq!(all[1].risk, EventRisk::Unclassified, "unknown");
}
