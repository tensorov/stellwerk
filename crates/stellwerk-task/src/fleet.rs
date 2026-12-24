//! E-01: signed fleet worker enrollment over the `0006_fleet` schema.
//!
//! An enrollment is only stored after its Ed25519 signature verifies and its
//! deadline has not passed. A missing signature is `Unsigned`; a missing
//! capability is an explicit `CapabilityState::Unclassified`, never allowed.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use ring::signature::{self, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stellwerk_core::contract::RiskClass;
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::SqliteStore;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollmentRecord {
    pub member_id: String,
    pub identity: String,
    pub capabilities: BTreeSet<String>,
    pub public_key: String,
    pub expires_at_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEnrollment {
    pub record: EnrollmentRecord,
    pub signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnrolledMember {
    pub record: EnrollmentRecord,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityState {
    Allowed,
    Unclassified { capability: String },
}

#[derive(Debug, Error)]
pub enum EnrollmentError {
    #[error("enrollment has no signature")]
    Unsigned,
    #[error("enrollment signature does not verify")]
    BadSignature,
    #[error("enrollment signing key is invalid")]
    InvalidKey,
    #[error("enrollment public key is not 32-byte hex")]
    InvalidPublicKey,
    #[error("enrollment expired at {expires_at_unix}")]
    Expired { expires_at_unix: u64 },
    #[error("enrollment field `{0}` is empty")]
    InvalidRecord(&'static str),
    #[error("enrollment store: {0}")]
    Store(String),
    #[error("enrollment serialization: {0}")]
    Serialization(#[from] serde_json::Error),
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if !text.is_ascii() || text.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (index, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        out[index] = digit(pair[0])? * 16 + digit(pair[1])?;
    }
    Some(out)
}

fn push_field(out: &mut String, value: &str) {
    out.push_str(&format!("{}:{value}\n", value.len()));
}

/// Canonical bytes covered by the enrollment signature.
pub fn enrollment_payload(record: &EnrollmentRecord) -> Vec<u8> {
    let mut out = String::from("stellwerk.fleet.enrollment.v1\n");
    push_field(&mut out, &record.member_id);
    push_field(&mut out, &record.identity);
    for capability in &record.capabilities {
        push_field(&mut out, &format!("capability={capability}"));
    }
    push_field(&mut out, &record.public_key);
    push_field(&mut out, &record.expires_at_unix.to_string());
    out.into_bytes()
}

pub fn public_key_hex(pkcs8: &[u8]) -> Result<String, EnrollmentError> {
    let key = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| EnrollmentError::InvalidKey)?;
    Ok(hex(key.public_key().as_ref()))
}

pub fn sign_enrollment(record: &EnrollmentRecord, pkcs8: &[u8]) -> Result<String, EnrollmentError> {
    let key = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| EnrollmentError::InvalidKey)?;
    Ok(hex(key.sign(&enrollment_payload(record)).as_ref()))
}

fn validate_record(record: &EnrollmentRecord) -> Result<(), EnrollmentError> {
    if record.member_id.trim().is_empty() {
        return Err(EnrollmentError::InvalidRecord("member_id"));
    }
    if record.identity.trim().is_empty() {
        return Err(EnrollmentError::InvalidRecord("identity"));
    }
    if decode_hex::<32>(&record.public_key).is_none() {
        return Err(EnrollmentError::InvalidPublicKey);
    }
    Ok(())
}

pub fn verify_enrollment(
    signed: &SignedEnrollment,
    now_unix: u64,
) -> Result<EnrolledMember, EnrollmentError> {
    validate_record(&signed.record)?;
    let signature = signed
        .signature
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .ok_or(EnrollmentError::Unsigned)?;
    let public =
        decode_hex::<32>(&signed.record.public_key).ok_or(EnrollmentError::InvalidPublicKey)?;
    let tag = decode_hex::<64>(signature).ok_or(EnrollmentError::BadSignature)?;
    UnparsedPublicKey::new(&signature::ED25519, public)
        .verify(&enrollment_payload(&signed.record), &tag)
        .map_err(|_| EnrollmentError::BadSignature)?;
    if signed.record.expires_at_unix <= now_unix {
        return Err(EnrollmentError::Expired {
            expires_at_unix: signed.record.expires_at_unix,
        });
    }
    Ok(EnrolledMember {
        record: signed.record.clone(),
        signature: signature.to_owned(),
    })
}

pub fn capability_state(member: &EnrolledMember, capability: &str) -> CapabilityState {
    if member.record.capabilities.contains(capability) {
        CapabilityState::Allowed
    } else {
        CapabilityState::Unclassified {
            capability: capability.to_owned(),
        }
    }
}

/// Enrollment and listing API backed by the migrated fleet schema.
#[derive(Debug, Clone)]
pub struct FleetStore {
    path: PathBuf,
}

impl FleetStore {
    pub fn open(path: &Path) -> Result<Self, EnrollmentError> {
        SqliteStore::open(path).map_err(|error| EnrollmentError::Store(error.to_string()))?;
        Ok(Self {
            path: path.to_owned(),
        })
    }

    fn connect(&self) -> Result<Connection, EnrollmentError> {
        Connection::open(&self.path).map_err(|error| EnrollmentError::Store(error.to_string()))
    }

    pub fn enroll(
        &self,
        signed: &SignedEnrollment,
        now_unix: u64,
    ) -> Result<EnrolledMember, EnrollmentError> {
        let member = verify_enrollment(signed, now_unix)?;
        let capabilities = serde_json::to_string(&member.record.capabilities)?;
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO fleet_member
             (id, identity, capabilities, public_key, signature, expires_at_unix, enrolled_at_unix)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                member.record.member_id,
                member.record.identity,
                capabilities,
                member.record.public_key,
                member.signature,
                member.record.expires_at_unix as i64,
                now_unix as i64,
            ],
        )
        .map_err(|error| EnrollmentError::Store(error.to_string()))?;
        Ok(member)
    }

    pub fn list(&self) -> Result<Vec<EnrolledMember>, EnrollmentError> {
        let conn = self.connect()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, identity, capabilities, public_key, signature, expires_at_unix
                 FROM fleet_member ORDER BY id",
            )
            .map_err(|error| EnrollmentError::Store(error.to_string()))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(|error| EnrollmentError::Store(error.to_string()))?;
        let mut members = Vec::new();
        for row in rows {
            let (member_id, identity, capabilities, public_key, signature, expires_at) =
                row.map_err(|error| EnrollmentError::Store(error.to_string()))?;
            members.push(EnrolledMember {
                record: EnrollmentRecord {
                    member_id,
                    identity,
                    capabilities: serde_json::from_str(&capabilities)?,
                    public_key,
                    expires_at_unix: expires_at.try_into().map_err(|_| {
                        EnrollmentError::Store(format!("negative expires_at: {expires_at}"))
                    })?,
                },
                signature,
            });
        }
        Ok(members)
    }
}

/// A declared trigger. Every present constraint must match; absent constraints
/// are deliberately unconstrained, while an absent caller risk is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetTrigger {
    pub id: String,
    pub priority: u32,
    pub path: Option<String>,
    pub risk: Option<RiskClass>,
    pub tags: BTreeSet<String>,
    pub task_template: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerInput {
    pub path: String,
    pub risk: ToolRisk,
    pub tags: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerOutcome {
    Matched {
        task_id: String,
        trigger_id: String,
        priority: u32,
    },
    NoMatch,
    Ambiguous {
        priority: u32,
        trigger_ids: Vec<String>,
    },
    UnclassifiedRisk,
}

pub fn evaluate_triggers(triggers: &[FleetTrigger], input: &TriggerInput) -> TriggerOutcome {
    let ToolRisk::Classified(risk) = input.risk else {
        return TriggerOutcome::UnclassifiedRisk;
    };
    let candidates: Vec<&FleetTrigger> = triggers
        .iter()
        .filter(|trigger| trigger_matches(trigger, input, risk))
        .collect();
    let Some(priority) = candidates.iter().map(|trigger| trigger.priority).max() else {
        return TriggerOutcome::NoMatch;
    };
    let mut winners: Vec<&FleetTrigger> = candidates
        .into_iter()
        .filter(|trigger| trigger.priority == priority)
        .collect();
    winners.sort_by(|left, right| left.id.cmp(&right.id));
    if winners.len() > 1 {
        return TriggerOutcome::Ambiguous {
            priority,
            trigger_ids: winners
                .into_iter()
                .map(|trigger| trigger.id.clone())
                .collect(),
        };
    }
    let Some(winner) = winners.first() else {
        return TriggerOutcome::NoMatch;
    };
    TriggerOutcome::Matched {
        task_id: deterministic_task_id(&winner.id, input, risk),
        trigger_id: winner.id.clone(),
        priority,
    }
}

fn trigger_matches(trigger: &FleetTrigger, input: &TriggerInput, risk: RiskClass) -> bool {
    let path_ok = match &trigger.path {
        Some(pattern) => path_matches(pattern, &input.path),
        None => true,
    };
    let risk_ok = match trigger.risk {
        Some(wanted) => wanted == risk,
        None => true,
    };
    path_ok && risk_ok && trigger.tags.is_subset(&input.tags)
}

fn path_matches(pattern: &str, path: &str) -> bool {
    if pattern.is_empty() {
        return false;
    }
    if pattern.ends_with('/') {
        return path.starts_with(pattern);
    }
    path == pattern
        || path
            .strip_prefix(pattern)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn deterministic_task_id(trigger_id: &str, input: &TriggerInput, risk: RiskClass) -> String {
    let mut canonical = String::from("stellwerk.fleet.trigger.v1\n");
    push_field(&mut canonical, trigger_id);
    push_field(&mut canonical, &format!("{risk:?}"));
    push_field(&mut canonical, &input.path);
    for tag in &input.tags {
        push_field(&mut canonical, tag);
    }
    let digest = Sha256::digest(canonical.as_bytes());
    format!("fleet-task-{}", hex(&digest[..16]))
}
