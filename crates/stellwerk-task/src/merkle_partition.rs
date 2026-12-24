//! E-06: tenant/epoch-partitioned Merkle checkpoints (ADR-0034).
//!
//! Missing or empty partitions are explicit `Unclassified` states, never an
//! empty root that verifies. Checkpoints bind the partition key, root hash and
//! leaf count. Receipt v1 is neither rewritten nor consulted here.

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};
use stellwerk_core::contract::{Event, EventRisk, EventSource};
use thiserror::Error;

pub const CHECKPOINT_EVENT: &str = "ledger.partition.checkpoint";
pub const CHECKPOINT_VERSION: &str = "stellwerk.ledger.partition.checkpoint.v1";
const LEAF_DOMAIN: &[u8] = b"stellwerk.ledger.partition.leaf.v1\0";
const NODE_DOMAIN: &[u8] = b"stellwerk.merkle.partition.node.v1\0";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionKey {
    pub tenant_id: String,
    pub epoch: u64,
}

fn validate_key(key: &PartitionKey) -> Result<(), MerkleError> {
    if key.tenant_id.trim().is_empty() {
        return Err(MerkleError::InvalidInput("tenant_id"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerLeaf {
    pub id: String,
    pub payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartitionRoot {
    pub partition: PartitionKey,
    pub root_hash: String,
    pub leaf_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PartitionState {
    Rooted(PartitionRoot),
    Unclassified {
        partition: PartitionKey,
        reason: String,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum MerkleError {
    #[error("invalid partition input `{0}`")]
    InvalidInput(&'static str),
    #[error("partition has no leaves")]
    EmptyPartition,
    #[error("root mismatch: expected {0}, got {1}")]
    RootMismatch(String, String),
    #[error("partition checkpoint does not bind the partition root")]
    CheckpointMismatch,
}

fn encode_field(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    out.extend_from_slice(bytes);
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn leaf_digest(partition: &PartitionKey, leaf: &LedgerLeaf) -> [u8; 32] {
    let mut input = Vec::with_capacity(160 + leaf.id.len() + leaf.payload.len());
    input.extend_from_slice(LEAF_DOMAIN);
    encode_field(&mut input, partition.tenant_id.as_bytes());
    input.extend_from_slice(&partition.epoch.to_be_bytes());
    encode_field(&mut input, leaf.id.as_bytes());
    encode_field(&mut input, leaf.payload.as_bytes());
    digest(&input)
}

fn node_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut input = Vec::with_capacity(NODE_DOMAIN.len() + 64);
    input.extend_from_slice(NODE_DOMAIN);
    input.extend_from_slice(left);
    input.extend_from_slice(right);
    digest(&input)
}

pub fn partition_root(
    partition: &PartitionKey,
    leaves: &[LedgerLeaf],
) -> Result<PartitionRoot, MerkleError> {
    validate_key(partition)?;
    if leaves.is_empty() {
        return Err(MerkleError::EmptyPartition);
    }
    let mut seen = BTreeSet::new();
    let mut level = Vec::with_capacity(leaves.len());
    for leaf in leaves {
        if leaf.id.trim().is_empty() {
            return Err(MerkleError::InvalidInput("leaf.id"));
        }
        if !seen.insert(leaf.id.as_str()) {
            return Err(MerkleError::InvalidInput("duplicate leaf id"));
        }
        level.push(leaf_digest(partition, leaf));
    }
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut index = 0;
        while index + 1 < level.len() {
            next.push(node_hash(&level[index], &level[index + 1]));
            index += 2;
        }
        if index < level.len() {
            next.push(level[index]);
        }
        level = next;
    }
    Ok(PartitionRoot {
        partition: partition.clone(),
        root_hash: hex(&level[0]),
        leaf_count: leaves.len(),
    })
}

pub fn verify_partition(
    partition: &PartitionKey,
    leaves: &[LedgerLeaf],
    expected_root: &str,
) -> Result<PartitionRoot, MerkleError> {
    let root = partition_root(partition, leaves)?;
    if root.root_hash == expected_root {
        return Ok(root);
    }
    let actual = root.root_hash.clone();
    Err(MerkleError::RootMismatch(expected_root.to_owned(), actual))
}

pub fn checkpoint_event(
    root: &PartitionRoot,
    task_id: &str,
    ts: &str,
) -> Result<Event, MerkleError> {
    let hash = root.root_hash.as_bytes();
    let valid_hash = hash.len() == 64
        && hash
            .iter()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'));
    if root.leaf_count == 0 || !valid_hash {
        return Err(MerkleError::InvalidInput("root"));
    }
    validate_key(&root.partition)?;
    if task_id.trim().is_empty() || ts.trim().is_empty() {
        return Err(MerkleError::InvalidInput("task_id or ts"));
    }
    let mut payload = BTreeMap::new();
    payload.insert("version".to_owned(), CHECKPOINT_VERSION.to_owned());
    payload.insert("task_id".to_owned(), task_id.to_owned());
    payload.insert("tenant_id".to_owned(), root.partition.tenant_id.clone());
    payload.insert("epoch".to_owned(), root.partition.epoch.to_string());
    payload.insert("root_hash".to_owned(), root.root_hash.clone());
    payload.insert("leaf_count".to_owned(), root.leaf_count.to_string());
    Ok(Event {
        id: format!(
            "partition-checkpoint:{}:{}:{}",
            root.partition.tenant_id, root.partition.epoch, root.root_hash
        ),
        source: EventSource::System,
        event_type: CHECKPOINT_EVENT.to_owned(),
        actor: "system".to_owned(),
        workspace: None,
        risk: EventRisk::NotApplicable,
        payload,
        ts: ts.to_owned(),
    })
}

pub fn verify_checkpoint_event(event: &Event, root: &PartitionRoot) -> Result<(), MerkleError> {
    let task_id = event
        .payload
        .get("task_id")
        .ok_or(MerkleError::InvalidInput("task_id"))?;
    let expected = checkpoint_event(root, task_id, &event.ts)?;
    (event == &expected)
        .then_some(())
        .ok_or(MerkleError::CheckpointMismatch)
}

#[derive(Debug, Clone, Default)]
pub struct PartitionedLedger {
    partitions: BTreeMap<PartitionKey, Vec<LedgerLeaf>>,
}

impl PartitionedLedger {
    pub fn append(&mut self, key: PartitionKey, leaf: LedgerLeaf) -> Result<(), MerkleError> {
        validate_key(&key)?;
        if leaf.id.trim().is_empty() {
            return Err(MerkleError::InvalidInput("leaf.id"));
        }
        self.partitions.entry(key).or_default().push(leaf);
        Ok(())
    }

    pub fn state(&self, key: &PartitionKey) -> Result<PartitionState, MerkleError> {
        validate_key(key)?;
        match self.partitions.get(key) {
            None => Ok(PartitionState::Unclassified {
                partition: key.clone(),
                reason: "partition_missing".to_owned(),
            }),
            Some(leaves) => Ok(PartitionState::Rooted(partition_root(key, leaves)?)),
        }
    }
}
