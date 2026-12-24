//! E-06: partitioned Merkle roots, bound checkpoint events, explicit missing
//! partition state, tamper detection on replay, and unchanged receipt v1.

use std::collections::BTreeMap;

use stellwerk_core::contract::{Event, EventRisk, EventSource, RiskClass};
use stellwerk_task::merkle_partition::{
    checkpoint_event, partition_root, verify_checkpoint_event, verify_partition, LedgerLeaf,
    MerkleError, PartitionKey, PartitionState, PartitionedLedger, CHECKPOINT_EVENT,
    CHECKPOINT_VERSION,
};
use stellwerk_task::receipt::{
    chain, chain_tail, hash_receipt, verify_chain, ReceiptV1, CALL_EVENT, RECEIPT_VERSION,
};

fn key(tenant: &str, epoch: u64) -> PartitionKey {
    PartitionKey {
        tenant_id: tenant.to_owned(),
        epoch,
    }
}

fn leaf(id: &str, payload: &str) -> LedgerLeaf {
    LedgerLeaf {
        id: id.to_owned(),
        payload: payload.to_owned(),
    }
}

fn leaves() -> Vec<LedgerLeaf> {
    vec![
        leaf("leaf-1", "run completed"),
        leaf("leaf-2", "receipt hash preserved"),
        leaf("leaf-3", "checkpoint appended"),
    ]
}

fn populated(partition: &PartitionKey, leaves: &[LedgerLeaf]) -> PartitionedLedger {
    let mut ledger = PartitionedLedger::default();
    for item in leaves {
        ledger
            .append(partition.clone(), item.clone())
            .expect("append leaf");
    }
    ledger
}

fn call_event() -> Event {
    let mut payload = BTreeMap::new();
    payload.insert("task_id".to_owned(), "task-v1".to_owned());
    payload.insert("tool".to_owned(), "read".to_owned());
    payload.insert("module".to_owned(), "fs".to_owned());
    payload.insert("status".to_owned(), "succeeded".to_owned());
    payload.insert("interactive".to_owned(), "false".to_owned());
    payload.insert("output_sha256".to_owned(), "00".repeat(32));
    Event {
        id: "task-v1-call-00000000".to_owned(),
        source: EventSource::OpenCode,
        event_type: CALL_EVENT.to_owned(),
        actor: "agent".to_owned(),
        workspace: Some("ws-v1".to_owned()),
        risk: EventRisk::Classified(RiskClass::R1),
        payload,
        ts: "2026-12-18T00:00:00Z".to_owned(),
    }
}

#[test]
fn distinct_partitions_produce_distinct_roots() {
    let leaves = leaves();
    let tenant_a = key("tenant-a", 7);
    let tenant_b = key("tenant-b", 7);
    let next_epoch = key("tenant-a", 8);

    let a = partition_root(&tenant_a, &leaves).expect("root a");
    let b = partition_root(&tenant_b, &leaves).expect("root b");
    let c = partition_root(&next_epoch, &leaves).expect("root epoch 8");

    assert_ne!(a.root_hash, b.root_hash, "tenant must separate roots");
    assert_ne!(a.root_hash, c.root_hash, "epoch must separate roots");
    assert_eq!(a.leaf_count, leaves.len());
    assert_eq!(a.root_hash.len(), 64);
    assert_eq!(partition_root(&tenant_a, &leaves).expect("same input"), a);
}

#[test]
fn checkpoint_event_binds_root_and_partition() {
    let partition = key("tenant-a", 7);
    let root = partition_root(&partition, &leaves()).expect("root");
    let event = checkpoint_event(&root, "task-1", "2026-12-18T00:01:00Z").expect("event");

    assert_eq!(event.event_type, CHECKPOINT_EVENT);
    assert_eq!(event.source, EventSource::System);
    assert_eq!(event.actor, "system");
    assert_eq!(event.risk, EventRisk::NotApplicable);
    assert_eq!(event.workspace, None);
    assert_eq!(
        event.payload.get("version").map(String::as_str),
        Some(CHECKPOINT_VERSION)
    );
    assert_eq!(
        event.payload.get("root_hash").map(String::as_str),
        Some(root.root_hash.as_str())
    );
    assert_eq!(
        event.payload.get("tenant_id").map(String::as_str),
        Some("tenant-a")
    );
    assert_eq!(event.payload.get("epoch").map(String::as_str), Some("7"));
    assert_eq!(
        event.payload.get("leaf_count").map(String::as_str),
        Some("3")
    );
    assert_eq!(
        event.id,
        format!("partition-checkpoint:tenant-a:7:{}", root.root_hash)
    );
    verify_checkpoint_event(&event, &root).expect("checkpoint verifies");

    let other_root = partition_root(&key("tenant-b", 7), &leaves()).expect("other root");
    assert_eq!(
        verify_checkpoint_event(&event, &other_root),
        Err(MerkleError::CheckpointMismatch)
    );

    let mut tampered = event.clone();
    tampered
        .payload
        .insert("root_hash".to_owned(), "0".repeat(64));
    assert_eq!(
        verify_checkpoint_event(&tampered, &root),
        Err(MerkleError::CheckpointMismatch)
    );

    let mut wrong_epoch = event.clone();
    wrong_epoch
        .payload
        .insert("epoch".to_owned(), "8".to_owned());
    assert_eq!(
        verify_checkpoint_event(&wrong_epoch, &root),
        Err(MerkleError::CheckpointMismatch)
    );
}

#[test]
fn missing_partition_is_unclassified_not_an_empty_root() {
    let present = key("tenant-a", 7);
    let missing = key("tenant-b", 7);
    let ledger = populated(&present, &leaves());

    match ledger.state(&present).expect("present state") {
        PartitionState::Rooted(root) => assert_eq!(root.leaf_count, 3),
        other => panic!("expected rooted partition, got {other:?}"),
    }
    assert_eq!(
        ledger.state(&missing).expect("missing state"),
        PartitionState::Unclassified {
            partition: missing.clone(),
            reason: "partition_missing".to_owned(),
        }
    );
    assert_eq!(
        partition_root(&missing, &[]),
        Err(MerkleError::EmptyPartition)
    );
    assert_eq!(
        verify_partition(&missing, &[], &"00".repeat(32)),
        Err(MerkleError::EmptyPartition)
    );
}

#[test]
fn replay_detects_a_tampered_or_dropped_leaf() {
    let partition = key("tenant-a", 7);
    let leaves = leaves();
    let root = partition_root(&partition, &leaves).expect("root");
    assert_eq!(
        verify_partition(&partition, &leaves, &root.root_hash).expect("valid replay"),
        root
    );

    let mut tampered_leaves = leaves.clone();
    tampered_leaves[1].payload.push_str(" (tampered)");
    let error = verify_partition(&partition, &tampered_leaves, &root.root_hash)
        .expect_err("tampered leaf must not verify");
    match error {
        MerkleError::RootMismatch(expected, actual) => {
            assert_eq!(expected, root.root_hash);
            assert_ne!(actual, root.root_hash);
        }
        other => panic!("expected root mismatch, got {other:?}"),
    }

    assert_eq!(
        verify_partition(&partition, &leaves[..2], &root.root_hash),
        Err(MerkleError::RootMismatch(
            root.root_hash.clone(),
            partition_root(&partition, &leaves[..2])
                .expect("dropped root")
                .root_hash,
        ))
    );
    assert_eq!(
        verify_partition(&partition, &[], &root.root_hash),
        Err(MerkleError::EmptyPartition)
    );
}

#[test]
fn receipt_v1_verification_is_unchanged() {
    let call = call_event();
    let checkpoint = checkpoint_event(
        &partition_root(&key("tenant-a", 7), &leaves()).expect("root"),
        "task-1",
        "2026-12-18T00:01:00Z",
    )
    .expect("checkpoint");

    let receipt = ReceiptV1::from_event(&call).expect("v1 receipt");
    assert_eq!(receipt.version, RECEIPT_VERSION);
    assert_eq!(receipt.hash, hash_receipt(&receipt));
    assert_eq!(
        receipt.hash,
        "2ef07864d85deeb2b06d7227f39f3590b8e3b736f600811936b87bef6a2a400d"
    );

    let receipts = vec![receipt];
    let tail = chain_tail(&receipts);
    assert_eq!(verify_chain(&receipts, 1, &tail), Ok(()));
    assert_eq!(
        verify_chain(&receipts, 1, &"ff".repeat(32)),
        Err(stellwerk_task::receipt::VerifyError::Tail {
            expected: "ff".repeat(32),
            actual: tail,
        })
    );

    let chained = chain(&[call, checkpoint]).expect("v1 chain ignores checkpoints");
    assert_eq!(chained.len(), 1);
    assert_eq!(chained[0], receipts[0]);
}
