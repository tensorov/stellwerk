//! # Evidence v2: explicit policy identity and explicit unknown states
//!
//! V1 evidence records can say nothing about *which* policy authorised them:
//! `policy_digest` is optional and often absent. V2 makes the policy reference a
//! required part of the record, but absence is still a first-class state
//! (`Unclassified`), never a fabricated `PolicyRef` (law 6).
//!
//! Three rules drive this module:
//!
//! - a record is constructed only with an explicit [`PolicyState`];
//! - a missing `ToolAttestation` is [`AttestationState::Unknown`] — neither a
//!   validation success nor a validation failure;
//! - the v1 adapter preserves every known field and every unrecognised JSON key
//!   (in a deterministic ordered map), and never promotes a missing or malformed
//!   `policy_digest` to a valid policy.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Every key v1 `EvidenceEntry` knows. Anything else is preserved, not dropped.
fn is_v1_field(key: &str) -> bool {
    matches!(
        key,
        "id" | "task_id"
            | "kind"
            | "command"
            | "result_hash"
            | "ts"
            | "recipe_digest"
            | "policy_digest"
            | "model_fingerprint"
            | "commit_sha"
    )
}

/// Evidence kinds represented by v2. `Refuted` remains v1-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum EvidenceKindV2 {
    ModelClaim,
    ToolAttestation,
    Validation,
}

impl EvidenceKindV2 {
    fn from_wire(raw: &str) -> Result<Self, EvidenceV2Error> {
        match raw {
            "ModelClaim" => Ok(Self::ModelClaim),
            "ToolAttestation" => Ok(Self::ToolAttestation),
            "Validation" => Ok(Self::Validation),
            "Refuted" => Err(EvidenceV2Error::UnsupportedKind("Refuted")),
            other => Err(EvidenceV2Error::UnknownKind(other.to_owned())),
        }
    }
}

/// A lowercase SHA-256 digest in hex. Parsing validates the shape, so a
/// malformed hash is a typed error rather than a string that looks like evidence.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct HashHex(String);

impl HashHex {
    /// Parse a 64-character lowercase hex digest.
    pub fn parse(raw: &str) -> Result<Self, EvidenceV2Error> {
        Self::parse_field("hash", raw)
    }

    fn parse_field(field: &'static str, raw: &str) -> Result<Self, EvidenceV2Error> {
        let valid = raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if valid {
            Ok(Self(raw.to_owned()))
        } else {
            Err(EvidenceV2Error::MalformedHash {
                field,
                value: raw.to_owned(),
            })
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for HashHex {
    type Error = EvidenceV2Error;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value)
    }
}

impl From<HashHex> for String {
    fn from(value: HashHex) -> Self {
        value.0
    }
}

/// Why no valid policy reference exists. Reasons stay distinct: "nobody supplied
/// a policy" and "a policy field was malformed" lead to different investigations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UnclassifiedReason {
    Missing,
    Blank,
    Malformed,
    NotAString,
}

/// The policy identity that authorised an evidence record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PolicyState {
    /// A complete policy row was resolved.
    Classified(PolicyRefV2),
    /// V1 carried a valid digest but no id/version/rule. The digest is kept for
    /// forensics, but this is not a `PolicyRef` and must not be treated as one.
    DigestOnly { digest: HashHex },
    /// No usable policy. Explicitly not a policy, and never a default `Allow`.
    Unclassified { reason: UnclassifiedReason },
}

/// A validated policy reference. Fields mirror `runner::PolicyRef`, which has no
/// serde derives, so v2 carries its own serialisable, hash-validating form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRefV2 {
    pub policy_id: String,
    pub version: u64,
    pub digest: HashHex,
    pub rule_id: String,
    pub reason_code: String,
}

/// A v2 evidence record. `policy` is not optional: the caller must state whether
/// a policy was resolved, so there is no `Default` that fabricates one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvidenceV2 {
    pub id: String,
    pub task_id: String,
    pub kind: EvidenceKindV2,
    pub command: String,
    pub result_hash: HashHex,
    pub ts: String,
    pub policy: PolicyState,
    /// Preserved verbatim from v1. `None` is v1's explicit "not applicable".
    pub recipe_digest: Option<String>,
    pub model_fingerprint: Option<String>,
    /// Preserved verbatim from v1 (40- or 64-hex in practice).
    pub commit_sha: Option<String>,
    /// Unrecognised JSON keys, sorted so serialization is deterministic and no
    /// field is silently dropped.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Whether a chain can present a tool attestation at all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttestationState {
    /// A `ToolAttestation` exists; carries its explicit policy state.
    Attested { policy: PolicyState },
    /// No `ToolAttestation` exists. This is `Unknown`: not a validation success
    /// and not a validation failure.
    Unknown,
}

/// Classify a chain by the presence of a tool attestation. Absence is a state of
/// its own; it is never mapped to `Validated`/`Failed`.
pub fn attestation_state(chain: &[EvidenceV2]) -> AttestationState {
    chain
        .iter()
        .find(|entry| entry.kind == EvidenceKindV2::ToolAttestation)
        .map_or(AttestationState::Unknown, |entry| {
            AttestationState::Attested {
                policy: entry.policy.clone(),
            }
        })
}

/// Typed failures. Variants remain distinguishable: a malformed hash is not the
/// same observation as an unknown kind or a missing field.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum EvidenceV2Error {
    #[error("evidence field `{field}` is missing")]
    MissingField { field: &'static str },
    #[error("evidence field `{field}` has an unexpected type")]
    UnexpectedFieldType { field: &'static str },
    #[error("evidence kind `{0}` is unknown")]
    UnknownKind(String),
    #[error("evidence kind `{0}` is not represented in evidence v2")]
    UnsupportedKind(&'static str),
    #[error("evidence field `{field}` is malformed hex: `{value}`")]
    MalformedHash { field: &'static str, value: String },
    #[error("evidence v1 JSON must be an object")]
    NotAnObject,
}

/// Convert v1 JSON into v2. Known fields are carried over; unknown keys are kept
/// in `extra`; a missing or malformed policy digest is `Unclassified`.
pub fn from_v1_json(value: &serde_json::Value) -> Result<EvidenceV2, EvidenceV2Error> {
    let object = value.as_object().ok_or(EvidenceV2Error::NotAnObject)?;
    let string = |field: &'static str| -> Result<String, EvidenceV2Error> {
        match object.get(field) {
            Some(serde_json::Value::String(value)) => Ok(value.clone()),
            Some(_) => Err(EvidenceV2Error::UnexpectedFieldType { field }),
            None => Err(EvidenceV2Error::MissingField { field }),
        }
    };
    let optional = |field: &'static str| -> Result<Option<String>, EvidenceV2Error> {
        match object.get(field) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(serde_json::Value::String(value)) => Ok(Some(value.clone())),
            Some(_) => Err(EvidenceV2Error::UnexpectedFieldType { field }),
        }
    };
    let extra = object
        .iter()
        .filter(|(key, _)| !is_v1_field(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();

    Ok(EvidenceV2 {
        id: string("id")?,
        task_id: string("task_id")?,
        kind: EvidenceKindV2::from_wire(&string("kind")?)?,
        command: string("command")?,
        result_hash: HashHex::parse_field("result_hash", &string("result_hash")?)?,
        ts: string("ts")?,
        policy: policy_from_json(object.get("policy_digest")),
        recipe_digest: optional("recipe_digest")?,
        model_fingerprint: optional("model_fingerprint")?,
        commit_sha: optional("commit_sha")?,
        extra,
    })
}

fn policy_from_json(value: Option<&serde_json::Value>) -> PolicyState {
    match value {
        None | Some(serde_json::Value::Null) => PolicyState::Unclassified {
            reason: UnclassifiedReason::Missing,
        },
        Some(serde_json::Value::String(raw)) if raw.trim().is_empty() => {
            PolicyState::Unclassified {
                reason: UnclassifiedReason::Blank,
            }
        }
        Some(serde_json::Value::String(raw)) => match HashHex::parse(raw) {
            Ok(digest) => PolicyState::DigestOnly { digest },
            Err(_) => PolicyState::Unclassified {
                reason: UnclassifiedReason::Malformed,
            },
        },
        Some(_) => PolicyState::Unclassified {
            reason: UnclassifiedReason::NotAString,
        },
    }
}
