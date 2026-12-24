//! 1.08: A chain of evidence on a separate SQLite table.
//!
//! Four requirements, each failing on its own. The order must be mandatory:
//! `chain_tail` Not dependent on order, so it cannot prevent rearrangement.
//! Evidence protects precisely: `entries`. The Other `task_id` Obligatory return.
//! Empty, not "all records". The storage must RETURN: the record about which
//! nobody knows, and the record that was rejected looks the same (law 6).
//! The record without `Validation` reads as "waits for a person", not `Done` (solution 5).
//!
//! Importing through the public API of the key: `#[path]` Would have a second copy of the contract:
//! The discrepancy would be found in the other code.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use rusqlite::Connection;
use serde_json::json;

use stellwerk_task::evidence::{
    evaluate, evidence_status, model_claim, tool_attestation, EvidenceEntry, EvidenceKind,
    EvidenceLedger, EvidenceStatus, LedgerError,
};
use stellwerk_task::ledger_sqlite::SqliteEvidenceLedger;
use stellwerk_task::runner::{RunOutcome, StopReason, Verdict};

const TASK: &str = "t-ledger";
/// The time is fixed and the order of both test records is: the order should
/// come from the insertion sequence, not from `ts`.
const TS: &str = "2026-10-12T00:00:00Z";
const TEST_CMD: &str = "cargo test -p stellwerk-task --test ledger_sqlite";

/// Unique test catalog: parallel tests would divide one database and contaminate the order of records with each other.
/// Temporal catalog under the database. It is deleted after the run to prevent SQLite files from remaining.
static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

/// , to prevent SQLite files from remaining. `Drop`, to prevent SQLite files from remaining.
/// , to prevent SQLite files from remaining.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "stellwerk-ledger-{}-{}-{}",
            tag,
            std::process::id(),
            NEXT_DIR.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("A scratch directory is created.");
        Scratch { dir }
    }

    fn db(&self) -> PathBuf {
        self.dir.join("ledger.sqlite")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn open(scratch: &Scratch) -> SqliteEvidenceLedger {
    SqliteEvidenceLedger::open(&scratch.db()).expect("The ledger is opened.")
}

#[test]
fn entries_come_back_in_insertion_order() {
    let scratch = Scratch::new("order");
    let mut ledger = open(&scratch);

    let first = model_claim(TASK, "z-first", "h-1", TS);
    let second = model_claim(TASK, "a-second", "h-2", TS);
    ledger
        .append(&first)
        .expect("The first record is accepted.");
    ledger
        .append(&second)
        .expect("The second record is accepted.");

    let read = ledger.entries(TASK);
    assert_eq!(read.len(), 2, "Both records have been read: {read:?}");
    assert_eq!(read[0].id, "z-first", "The first added record is first.");
    assert_eq!(
        read[1].id, "a-second",
        "The second added record is second, despite its ID being lexicographically smaller — the order is based on insertion, not ID."
    );
    assert_eq!(
        read,
        vec![first, second],
        "The content and order match the order of the records."
    );
}

#[test]
fn entries_for_unknown_task_is_empty_not_everything() {
    let scratch = Scratch::new("foreign");
    let mut ledger = open(&scratch);

    ledger
        .append(&model_claim(TASK, "e-a", "h-a", TS))
        .expect("Task A's record is accepted.");
    ledger
        .append(&model_claim("task-b", "e-b", "h-b", TS))
        .expect("Task B is accepted.");

    let unknown = ledger.entries("task-c");
    assert!(
        unknown.is_empty(),
        "A foreign task cannot see foreign records, nor \"all records\": {unknown:?}"
    );
    assert_eq!(
        ledger.entries(TASK).len(),
        1,
        "A task sees exactly its own record."
    );
    assert_eq!(
        ledger.entries("task-b").len(),
        1,
        "The second task sees exactly its own record."
    );
}

#[test]
fn storage_failure_is_returned_not_lost() {
    let scratch = Scratch::new("failure");
    let mut ledger = open(&scratch);

    let entry = model_claim(TASK, "dup-id", "h", TS);
    ledger
        .append(&entry)
        .expect("The first record is accepted.");

    let err = ledger
        .append(&entry)
        .expect_err("The same ID results in a denial of storage, not a silent success.");
    match err {
        LedgerError::Unavailable { reason } => {
            assert!(
                !reason.trim().is_empty(),
                "The reason for the denial is preserved literally, otherwise the investigation gets a made-up answer. {reason:?}"
            );
        }
        LedgerError::Poisoned => panic!("duplicate id must not poison the mutex"),
    }
    assert_eq!(
        ledger.entries(TASK).len(),
        1,
        "The rejected record does not appear in the chain: the denial did not turn into a record."
    );
}

#[test]
fn entry_without_validation_reads_back_as_awaiting_human() {
    let scratch = Scratch::new("awaiting");
    let mut ledger = open(&scratch);

    ledger
        .append(&model_claim(TASK, "e-claim", "h-claim", TS))
        .expect("The model's assertion is accepted.");
    ledger
        .append(&tool_attestation(TASK, "e-tool", TEST_CMD, "h-tool", TS))
        .expect("The tool's authentication is accepted.");

    let chain = ledger.entries(TASK);
    assert_eq!(chain.len(), 2, "Both records returned. {chain:?}");
    assert_eq!(
        chain.iter().map(|entry| entry.kind).collect::<Vec<_>>(),
        vec![EvidenceKind::ModelClaim, EvidenceKind::ToolAttestation],
        "The record undergoes serialization without mutation."
    );
    assert_eq!(
        chain[1].command, TEST_CMD,
        "The verification command is read verbatim."
    );

    let status = evidence_status(&chain);
    assert_eq!(
        status,
        EvidenceStatus::AwaitingHumanValidation,
        "Proof exists, but no human decision — the result waits for a human."
    );
    assert_ne!(
        status,
        EvidenceStatus::HumanValidated,
        "Without Validation, the result is not accepted."
    );
    assert_ne!(
        status.label(),
        "Done",
        "Done is not declared until a human decides (decision 5)"
    );
}

#[test]
fn ledger_persists_across_reopen() {
    let scratch = Scratch::new("persist");
    {
        let mut ledger = open(&scratch);
        ledger
            .append(&model_claim(TASK, "e-1", "h-1", TS))
            .expect("The record is accepted.");
        ledger
            .append(&model_claim(TASK, "e-2", "h-2", TS))
            .expect("The record is accepted.");
    }

    let reopened = open(&scratch);
    let read = reopened.entries(TASK);
    assert_eq!(
        read.iter()
            .map(|entry| entry.id.as_str())
            .collect::<Vec<_>>(),
        vec!["e-1", "e-2"],
        "Records have survived re-opening of the database and preserved order."
    );
}

/// The tail, read from SQLite, must match
/// the tail of the same record in memory. `ts` It does not include the tail, so
/// the match checks only the field restoration, not the time.
fn expected_tail(entry: EvidenceEntry) -> String {
    let outcome = RunOutcome {
        stop_reason: StopReason::Stop,
        tool_steps: 2,
        turns: 3,
        total_input_tokens: 1_000,
        verdict: Verdict::Valid,
    };
    evaluate(&outcome, &[entry]).chain_tail_hash
}

/// The record captured before P03 is explicit. `null` in four binding fields.
/// it must return. `None`instead of rejecting the line: `entries` panics on error.
/// deserialization, and panicking on an old record would render the ledger unusable after.
/// End-to-end acceptance (part of the storage contract compatibility).
#[test]
fn old_ledger_rows_read_with_none_bindings() {
    let scratch = Scratch::new("pre-p03-null");
    drop(open(&scratch));

    let legacy = json!({
        "id": "legacy-null",
        "task_id": TASK,
        "kind": "ModelClaim",
        "command": "",
        "result_hash": "h-legacy-null",
        "ts": TS,
        "recipe_digest": null,
        "policy_digest": null,
        "model_fingerprint": null,
        "commit_sha": null,
    })
    .to_string();
    let conn = Connection::open(scratch.db()).expect("raw sqlite connection opens");
    conn.execute(
        "INSERT INTO evidence_ledger (task_id, id, data) VALUES (?1, ?2, ?3)",
        rusqlite::params![TASK, "legacy-null", legacy],
    )
    .expect("pre-P03 row inserted");
    drop(conn);

    let ledger = open(&scratch);
    let chain = ledger.entries(TASK);
    assert_eq!(
        chain.len(),
        1,
        "The old record is read, but not rejected: {chain:?}"
    );
    let entry = &chain[0];
    assert_eq!(
        entry.recipe_digest, None,
        "An explicit null recipe is None."
    );
    assert_eq!(
        entry.policy_digest, None,
        "An explicit null policy is None."
    );
    assert_eq!(
        entry.model_fingerprint, None,
        "An explicit null print model is None."
    );
    assert_eq!(entry.commit_sha, None, "An explicit null commit is None.");

    let expected = expected_tail(model_claim(TASK, "legacy-null", "h-legacy-null", TS));
    let tail = expected_tail(entry.clone());
    assert!(
        !tail.is_empty(),
        "The tail is calculated for the read old record, not left empty."
    );
    assert_eq!(
        tail, expected,
        "The tail of the old record matches the tail of the same record collected in memory."
    );
}

/// The recorded data before P03 may completely lack four binding keys:
/// `deny_unknown_fields` prevents extra keys, but the absence of `Option<T>` is
/// `None`, not an error. The second test closes precisely this path and also
/// records that an optional field that was supposed to be present is still rejected.
#[test]
fn old_ledger_rows_missing_bindings_read_as_none() {
    let scratch = Scratch::new("pre-p03-missing");
    drop(open(&scratch));

    let legacy = json!({
        "id": "legacy-missing",
        "task_id": TASK,
        "kind": "ModelClaim",
        "command": "",
        "result_hash": "h-legacy-missing",
        "ts": TS,
    })
    .to_string();
    let conn = Connection::open(scratch.db()).expect("raw sqlite connection opens");
    conn.execute(
        "INSERT INTO evidence_ledger (task_id, id, data) VALUES (?1, ?2, ?3)",
        rusqlite::params![TASK, "legacy-missing", legacy],
    )
    .expect("pre-P03 row without bindings inserted");
    drop(conn);

    let ledger = open(&scratch);
    let chain = ledger.entries(TASK);
    assert_eq!(
        chain.len(),
        1,
        "The old record without binding keys is read, not rejected: {chain:?}"
    );
    let entry = &chain[0];
    assert_eq!(
        entry.recipe_digest, None,
        "The missing key in the recipe is None, not an error."
    );
    assert_eq!(
        entry.policy_digest, None,
        "The missing key in the policy is None, not an error."
    );
    assert_eq!(
        entry.model_fingerprint, None,
        "The missing key in the model fingerprint is None, not an error."
    );
    assert_eq!(
        entry.commit_sha, None,
        "The missing key in the commit is None, not an error."
    );

    let expected = expected_tail(model_claim(TASK, "legacy-missing", "h-legacy-missing", TS));
    let tail = expected_tail(entry.clone());
    assert!(
        !tail.is_empty(),
        "The tail is calculated for the read old record without bindings."
    );
    assert_eq!(
        tail, expected,
        "The tail of the record without binding keys matches the tail of the same record in memory."
    );

    let corrupted = json!({
        "id": "corrupt",
        "task_id": TASK,
        "kind": "NotAKind",
        "command": "",
        "result_hash": "h-corrupt",
        "ts": TS,
    })
    .to_string();
    assert!(
        serde_json::from_str::<EvidenceEntry>(&corrupted).is_err(),
        "An unclean kind must be rejected, not read as a record."
    );
}
