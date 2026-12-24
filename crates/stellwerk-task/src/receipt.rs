//! Receipt v1/v2: link `run.call` and its hash chain.
//!
//! Format and order of fields v1 and v2 are specified `docs/receipt-v1.md`; here it is
//! executed. The hash is calculated not by JSON, but by long-prefix encoding:
//! otherwise the order of keys and escaping would determine whether 'that' is a receipt or not.
//!
//! V2 adds the policy identity (`policy_id`, `policy_version`, `policy_digest`,
//! `rule_id`, `reason_code`) to the same hash. V1 receipts remain readable as
//! integrity-only evidence; a v2 receipt is refused unless its rule resolves in
//! the `policy.checkpoint` written before the calls.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use ring::rand::SystemRandom;
use ring::signature::{self, Ed25519KeyPair, KeyPair};
use sha2::{Digest, Sha256};
use stellwerk_core::contract::{Event, EventRisk, EventSource};
use stellwerk_store::sqlite::SqliteStore;
use stellwerk_store::traits::EventStore;

// Snapshot support lives in `receipt::workspace`: the module is wired here so no
// fourth source file and no `lib.rs` change is required. Re-exporting the types
// keeps them reachable as `stellwerk_task::receipt::*`.
#[path = "workspace.rs"]
mod workspace;
pub use workspace::*;

type Policy = crate::runner::PolicyManifest;

pub const RECEIPT_VERSION: &str = "stellwerk.receipt.v1";
pub const RECEIPT_VERSION_V2: &str = "stellwerk.receipt.v2";
pub const RECEIPT_BUNDLE_VERSION: &str = "stellwerk.receipt-bundle.v1";
pub const RECEIPT_BUNDLE_MANIFEST_VERSION: &str = "stellwerk.receipt-bundle.manifest.v1";
pub const CALL_EVENT: &str = "run.call";
pub const CHAIN_EVENT: &str = "run.chain";
/// Payload keys carrying a receipt signature and its trusted key id.
pub const SIGNATURE_FIELD: &str = "signature";
pub const KID_FIELD: &str = "kid";
pub const KID_LEN: usize = 16;
/// Genesis predecessor for the first receipt in every chain.
///
/// This is `SHA-256("stellwerk-receipt-chain-v1")`.  It is a value, not a
/// value computed per verification, so a changed seed cannot silently make
/// old chains look self-consistent.
pub const GENESIS_PREV: &str = "67f9bf6f447899fcb885de8f1edad89e7ced790ff91f600797ad3bda345ed93b";

/// Policy source embedded at build time. It is shipped inside the bundle so an
/// offline verifier can replay the decision that authorised each call without
/// trusting the machine it runs on.
const BUNDLED_POLICY_SOURCE: &str = include_str!("../../../policy.toml");

/// One receipt v1.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReceiptV1 {
    pub version: String,
    pub task_id: String,
    pub call_id: String,
    pub tool: String,
    pub module: String,
    pub actor: String,
    pub workspace: Option<String>,
    pub status: String,
    pub risk: Option<String>,
    pub interactive: bool,
    pub output_sha256: Option<String>,
    pub reason: Option<String>,
    pub policy_id: Option<String>,
    pub policy_version: Option<String>,
    pub policy_digest: Option<String>,
    pub rule_id: Option<String>,
    pub reason_code: Option<String>,
    pub ts: String,
    pub prev: String,
    pub hash: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ReceiptError {
    #[error("receipt field `{0}` is missing")]
    MissingField(&'static str),
    #[error("receipt field `{0}` is invalid: {1}")]
    InvalidField(&'static str, String),
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum VerifyError {
    #[error("empty")]
    Empty,
    #[error("unanchored")]
    Unanchored,
    #[error("multiple_anchors")]
    MultipleAnchors,
    #[error("mismatch: receipt count anchor={expected}, actual={actual}")]
    Count { expected: u64, actual: u64 },
    #[error("mismatch: chain tail anchor={expected}, actual={actual}")]
    Tail { expected: String, actual: String },
    #[error("invalid_anchor: {0}")]
    InvalidAnchor(String),
    #[error("genesis_prev: expected {expected}, got {actual:?} at receipt {index}")]
    GenesisPrev {
        index: usize,
        expected: String,
        actual: String,
    },
    #[error("invalid_prev: receipt {index} has empty or null prev")]
    InvalidPrev { index: usize },
    #[error("broken_link: receipt {index} prev {actual} does not match {expected}")]
    BrokenLink {
        index: usize,
        expected: String,
        actual: String,
    },
    #[error("invalid_hash: receipt {index} hash {actual} does not match {expected}")]
    InvalidHash {
        index: usize,
        expected: String,
        actual: String,
    },
}

/// Final check. Absence of data is a separate `verdict`, and not success.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VerifyReport {
    pub verdict: String,
    pub task_id: String,
    pub receipt_count: u64,
    pub chain_tail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Receipts accepted without a signature in `--lenient` mode.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unsigned_records: Vec<String>,
}

/// `Strict` requires a verifiable signature on every receipt; `Lenient` keeps
/// chain verification available for legacy stores and reports unsigned records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyMode {
    Lenient,
    Strict,
}

/// Policy shipped inside the bundle. The source is the exact `policy.toml`
/// bytes embedded at build time, so an offline verifier replays the same rules
/// that authorised the calls instead of trusting its own install.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BundledPolicy {
    pub id: String,
    pub version: u64,
    pub digest: String,
    pub source: String,
}

/// Self-describing manifest. It never hashes itself: `content_sha256` covers
/// every other field of the bundle, so a re-hashed body can be compared with
/// the reported counts/tail without a circular dependency.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BundleManifest {
    pub version: String,
    pub task_id: String,
    pub receipt_count: u64,
    pub event_count: usize,
    pub chain_tail: String,
    pub events_sha256: String,
    pub policy_sha256: String,
    pub content_sha256: String,
    pub verify_command: String,
    /// Hash of the optional workspace snapshot. It is separate from
    /// `content_sha256` so bundles without a snapshot keep verifying exactly as
    /// before; when present, the snapshot is bound by this field alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_snapshot_sha256: Option<String>,
}

/// Portable JSON bundle: the events needed to replay one verified receipt chain.
/// Events, not receipts, are stored so the verifier recomputes the chain instead
/// of trusting exported hashes. The extra fields default to `None`/empty so a
/// legacy `{version, task_id, events}` bundle still parses.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptBundle {
    pub version: String,
    pub task_id: String,
    pub events: Vec<Event>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<BundleManifest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<BundledPolicy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_snapshot: Option<WorkspaceSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ExportReport {
    pub task_id: String,
    pub receipt_count: u64,
    pub chain_tail: String,
    pub path: String,
}

impl VerifyReport {
    pub fn is_verified(&self) -> bool {
        self.verdict == "verified"
    }

    fn failed(task_id: &str, receipt_count: u64, chain_tail: String, reason: String) -> Self {
        Self {
            verdict: "failed".to_owned(),
            task_id: task_id.to_owned(),
            receipt_count,
            chain_tail,
            reason: Some(reason),
            unsigned_records: Vec::new(),
        }
    }

    fn verified(
        task_id: &str,
        receipt_count: u64,
        chain_tail: String,
        unsigned_records: Vec<String>,
    ) -> Self {
        Self {
            verdict: "verified".to_owned(),
            task_id: task_id.to_owned(),
            receipt_count,
            chain_tail,
            reason: None,
            unsigned_records,
        }
    }
}

impl ReceiptV1 {
    /// Event projection `run.call` in the lane; `prev` — genesis.
    pub fn from_event(event: &Event) -> Result<Self, ReceiptError> {
        Self::from_event_with_prev(event, &genesis_hash())
    }

    fn from_event_with_prev(event: &Event, prev: &str) -> Result<Self, ReceiptError> {
        if event.event_type != CALL_EVENT {
            return Err(ReceiptError::InvalidField(
                "event_type",
                event.event_type.clone(),
            ));
        }
        let task_id = required(event, "task_id")?;
        let tool = required(event, "tool")?;
        let module = required(event, "module")?;
        let status = required(event, "status")?;
        let interactive = match event.payload.get("interactive").map(String::as_str) {
            Some("true") => true,
            Some("false") => false,
            Some(other) => return Err(ReceiptError::InvalidField("interactive", other.to_owned())),
            None => return Err(ReceiptError::MissingField("interactive")),
        };
        let call_id = required_text(&event.id, "call_id")?;
        let actor = required_text(&event.actor, "actor")?;
        let ts = required_text(&event.ts, "ts")?;
        let version = match event.payload.get("receipt_version").map(String::as_str) {
            Some(RECEIPT_VERSION) | None => RECEIPT_VERSION,
            Some(RECEIPT_VERSION_V2) => RECEIPT_VERSION_V2,
            Some(other) => {
                return Err(ReceiptError::InvalidField(
                    "receipt_version",
                    other.to_owned(),
                ))
            }
        };
        let v2 = version == RECEIPT_VERSION_V2;
        let policy_id = if v2 {
            Some(required(event, "policy_id")?.to_owned())
        } else {
            None
        };
        let policy_version = if v2 {
            Some(required(event, "policy_version")?.to_owned())
        } else {
            None
        };
        let policy_digest = if v2 {
            Some(required(event, "policy_digest")?.to_owned())
        } else {
            None
        };
        let rule_id = if v2 {
            Some(required(event, "rule_id")?.to_owned())
        } else {
            None
        };
        let reason_code = if v2 {
            Some(required(event, "reason_code")?.to_owned())
        } else {
            None
        };
        let mut receipt = Self {
            version: version.to_owned(),
            task_id: task_id.to_owned(),
            call_id: call_id.to_owned(),
            tool: tool.to_owned(),
            module: module.to_owned(),
            actor: actor.to_owned(),
            workspace: event.workspace.clone(),
            status: status.to_owned(),
            risk: event.payload.get("risk").cloned(),
            interactive,
            output_sha256: event.payload.get("output_sha256").cloned(),
            reason: event.payload.get("reason").cloned(),
            policy_id,
            policy_version,
            policy_digest,
            rule_id,
            reason_code,
            ts: ts.to_owned(),
            prev: prev.to_owned(),
            hash: String::new(),
        };
        receipt.hash = hash_receipt(&receipt);
        Ok(receipt)
    }
}

/// Canonical payload of the lane — exactly the bytes that are counted
/// [`hash_receipt`] and which are signed with Ed25519. `prev` are raw
/// as ASCII bytes, then the v1/v2 fields in documented order.
pub fn canonical_receipt_payload(receipt: &ReceiptV1) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(receipt.prev.as_bytes());
    encode_text(&mut out, &receipt.version);
    encode_text(&mut out, &receipt.task_id);
    encode_text(&mut out, &receipt.call_id);
    encode_text(&mut out, &receipt.tool);
    encode_text(&mut out, &receipt.module);
    encode_text(&mut out, &receipt.actor);
    encode_optional(&mut out, receipt.workspace.as_deref());
    encode_text(&mut out, &receipt.status);
    encode_optional(&mut out, receipt.risk.as_deref());
    out.push(receipt.interactive as u8);
    encode_optional(&mut out, receipt.output_sha256.as_deref());
    encode_optional(&mut out, receipt.reason.as_deref());
    if receipt.version == RECEIPT_VERSION_V2 {
        encode_optional(&mut out, receipt.policy_id.as_deref());
        encode_optional(&mut out, receipt.policy_version.as_deref());
        encode_optional(&mut out, receipt.policy_digest.as_deref());
        encode_optional(&mut out, receipt.rule_id.as_deref());
        encode_optional(&mut out, receipt.reason_code.as_deref());
    }
    encode_text(&mut out, &receipt.ts);
    out
}

/// Hash of the node: SHA-256 of [`canonical_receipt_payload`].
pub fn hash_receipt(receipt: &ReceiptV1) -> String {
    format!("{:x}", Sha256::digest(canonical_receipt_payload(receipt)))
}

pub fn genesis_hash() -> String {
    GENESIS_PREV.to_owned()
}

/// Errors from receipt signing and verification. A missing key, malformed key
/// material, and a failed signature are distinct states, never folded together.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SigningError {
    #[error("signing key unavailable: {0}")]
    KeyUnavailable(String),
    #[error("KeyMissing: {0}")]
    KeyMissing(String),
    #[error("invalid key material: {0}")]
    InvalidKey(String),
    #[error("bad signature")]
    BadSignature,
    #[error("key store error: {0}")]
    KeyStore(String),
    #[error("entropy source unavailable")]
    Entropy,
}

/// Raw Ed25519 public key (32 bytes) for out-of-band verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptPublicKey(Vec<u8>);

impl ReceiptPublicKey {
    /// Parse a raw Ed25519 public key. A key of any other length is rejected.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SigningError> {
        if bytes.len() != 32 {
            return Err(SigningError::InvalidKey(format!(
                "ed25519 public key must be 32 bytes, got {}",
                bytes.len()
            )));
        }
        Ok(Self(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// Stable key id: first 16 hex characters of SHA-256 over the raw public key.
pub fn key_id(public: &ReceiptPublicKey) -> String {
    let digest = format!("{:x}", Sha256::digest(public.as_bytes()));
    digest[..KID_LEN].to_owned()
}

/// Directory for trusted public keys: `$HOME/.local/share/stellwerk/keys`.
pub fn trusted_keys_dir() -> Result<PathBuf, SigningError> {
    let home = std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| SigningError::KeyStore("HOME is unset".to_owned()))?;
    Ok(PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("stellwerk")
        .join("keys"))
}

/// File-backed trusted public keyset. Absence is `KeyMissing`, never a skipped check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKeyStore {
    dir: PathBuf,
}

impl TrustedKeyStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn default_location() -> Result<Self, SigningError> {
        Ok(Self::new(trusted_keys_dir()?))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path_for(&self, kid: &str) -> Result<PathBuf, SigningError> {
        if kid.len() != KID_LEN
            || !kid
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(SigningError::KeyMissing(format!(
                "invalid key id `{kid}` (expected {KID_LEN} lowercase hex chars)"
            )));
        }
        Ok(self.dir.join(format!("{kid}.pub")))
    }

    pub fn load(&self, kid: &str) -> Result<ReceiptPublicKey, SigningError> {
        let path = self.path_for(kid)?;
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(SigningError::KeyMissing(format!(
                    "{kid} ({} not found)",
                    path.display()
                )))
            }
            Err(err) => return Err(SigningError::KeyStore(format!("{}: {err}", path.display()))),
        };
        let bytes = decode_hex(text.trim()).ok_or_else(|| {
            SigningError::InvalidKey(format!("{} is not 64 hex chars", path.display()))
        })?;
        let public = ReceiptPublicKey::from_bytes(&bytes)?;
        let actual = key_id(&public);
        if actual != kid {
            return Err(SigningError::InvalidKey(format!(
                "{} contains key id {actual}, expected {kid}",
                path.display()
            )));
        }
        Ok(public)
    }

    pub fn register(&self, public: &ReceiptPublicKey) -> Result<(String, PathBuf), SigningError> {
        fs::create_dir_all(&self.dir).map_err(|err| {
            SigningError::KeyStore(format!("create {}: {err}", self.dir.display()))
        })?;
        let kid = key_id(public);
        let path = self.path_for(&kid)?;
        let mut content = String::new();
        for byte in public.as_bytes() {
            content.push_str(&format!("{byte:02x}"));
        }
        content.push('\n');
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o644);
        }
        match options.open(&path) {
            Ok(mut file) => {
                file.write_all(content.as_bytes()).map_err(|err| {
                    SigningError::KeyStore(format!("write {}: {err}", path.display()))
                })?;
                file.sync_all().map_err(|err| {
                    SigningError::KeyStore(format!("sync {}: {err}", path.display()))
                })?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = fs::read_to_string(&path).map_err(|err| {
                    SigningError::KeyStore(format!("read {}: {err}", path.display()))
                })?;
                if existing != content {
                    return Err(SigningError::KeyStore(format!(
                        "{} already holds different key material",
                        path.display()
                    )));
                }
            }
            Err(err) => {
                return Err(SigningError::KeyStore(format!(
                    "create {}: {err}",
                    path.display()
                )))
            }
        }
        Ok((kid, path))
    }

    pub fn list(&self) -> Result<Vec<(String, PathBuf)>, SigningError> {
        let entries = match fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => {
                return Err(SigningError::KeyStore(format!(
                    "read {}: {err}",
                    self.dir.display()
                )))
            }
        };
        let mut keys = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|err| {
                SigningError::KeyStore(format!("read {}: {err}", self.dir.display()))
            })?;
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("pub") {
                continue;
            }
            let kid = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .ok_or_else(|| {
                    SigningError::InvalidKey(format!("non-UTF-8 key file {}", path.display()))
                })?
                .to_owned();
            self.load(&kid)?;
            keys.push((kid, path));
        }
        keys.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(keys)
    }
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if value.len() & 1 != 0 {
        return None;
    }
    let raw = value.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len() / 2);
    for pair in raw.chunks(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        bytes.push((hi << 4) | lo);
    }
    Some(bytes)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

/// Detached Ed25519 signature over [`canonical_receipt_payload`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptSignature(Vec<u8>);

impl ReceiptSignature {
    /// Wrap raw signature bytes. Anything but 64 bytes is not an Ed25519 signature.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SigningError> {
        if bytes.len() != 64 {
            return Err(SigningError::BadSignature);
        }
        Ok(Self(bytes.to_vec()))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Verify this detached signature against a receipt and a raw public key.
    ///
    /// The receipt's stored `hash` is recomputed first: a mutated hash or field
    /// is [`SigningError::BadSignature`] even when the signature bytes are intact.
    pub fn verify(
        &self,
        receipt: &ReceiptV1,
        public_key: &ReceiptPublicKey,
    ) -> Result<(), SigningError> {
        if receipt.hash != hash_receipt(receipt) {
            return Err(SigningError::BadSignature);
        }
        let key = signature::UnparsedPublicKey::new(&signature::ED25519, public_key.as_bytes());
        key.verify(&canonical_receipt_payload(receipt), &self.0)
            .map_err(|_| SigningError::BadSignature)
    }
}

/// Ed25519 signing key. Private key bytes stay in the key file and `ring`
/// handle and never enter `Debug`, `Display`, serialization, logs, or receipts.
pub struct ReceiptSigningKey {
    key_pair: Ed25519KeyPair,
}

impl std::fmt::Debug for ReceiptSigningKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ReceiptSigningKey(<redacted>)")
    }
}

impl ReceiptSigningKey {
    /// Generate a new key pair and write it as PKCS#8 to `path` with mode 0600.
    /// Fails instead of overwriting an existing file.
    pub fn generate(path: &Path) -> Result<Self, SigningError> {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| SigningError::Entropy)?;
        write_private_key(path, pkcs8.as_ref())?;
        let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())
            .map_err(|err| SigningError::InvalidKey(err.to_string()))?;
        Ok(Self { key_pair })
    }

    /// Load an existing PKCS#8 key from `path`. Never generates a key when the
    /// file is absent: a missing key is [`SigningError::KeyUnavailable`].
    pub fn load(path: &Path) -> Result<Self, SigningError> {
        let bytes = fs::read(path).map_err(|err| match err.kind() {
            std::io::ErrorKind::NotFound => {
                SigningError::KeyUnavailable(format!("{}: not found", path.display()))
            }
            _ => SigningError::KeyUnavailable(format!("{}: {err}", path.display())),
        })?;
        let key_pair = Ed25519KeyPair::from_pkcs8(&bytes)
            .map_err(|err| SigningError::InvalidKey(err.to_string()))?;
        Ok(Self { key_pair })
    }

    /// The public key for out-of-band verification. The private half is not exposed.
    pub fn public_key(&self) -> ReceiptPublicKey {
        ReceiptPublicKey(self.key_pair.public_key().as_ref().to_vec())
    }

    /// Sign the canonical payload of `receipt`. The signature is detached: it is
    /// not embedded in the receipt.
    pub fn sign(&self, receipt: &ReceiptV1) -> ReceiptSignature {
        let signature = self.key_pair.sign(&canonical_receipt_payload(receipt));
        ReceiptSignature(signature.as_ref().to_vec())
    }
}

/// Embed `kid` and a detached signature over the canonical receipt into a `run.call`
/// event. Existing signature fields are refused instead of overwritten.
pub fn sign_call_event(
    event: &mut Event,
    prev: &str,
    key: &ReceiptSigningKey,
) -> Result<(), ReceiptError> {
    if event.payload.contains_key(SIGNATURE_FIELD) || event.payload.contains_key(KID_FIELD) {
        return Err(ReceiptError::InvalidField(
            SIGNATURE_FIELD,
            "already present".to_owned(),
        ));
    }
    let receipt = ReceiptV1::from_event_with_prev(event, prev)?;
    let signature = key.sign(&receipt);
    let mut signature_hex = String::with_capacity(128);
    for byte in signature.as_bytes() {
        signature_hex.push_str(&format!("{byte:02x}"));
    }
    event
        .payload
        .insert(SIGNATURE_FIELD.to_owned(), signature_hex);
    event
        .payload
        .insert(KID_FIELD.to_owned(), key_id(&key.public_key()));
    Ok(())
}

/// Decode a receipt signature from an event payload. Missing is a distinct state.
fn event_signature(event: &Event) -> Result<Option<ReceiptSignature>, String> {
    let value = match event.payload.get(SIGNATURE_FIELD) {
        Some(value) => value,
        None => return Ok(None),
    };
    let bytes = decode_hex(value)
        .ok_or_else(|| format!("bad_signature: {} has non-hex signature", event.id))?;
    let signature = ReceiptSignature::from_bytes(&bytes).map_err(|_| {
        format!(
            "bad_signature: {} does not carry a 64-byte Ed25519 signature",
            event.id
        )
    })?;
    Ok(Some(signature))
}

fn write_private_key(path: &Path, bytes: &[u8]) -> Result<(), SigningError> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|err| SigningError::KeyStore(format!("{}: {err}", path.display())))?;
    file.write_all(bytes)
        .map_err(|err| SigningError::KeyStore(format!("write {}: {err}", path.display())))?;
    file.sync_all()
        .map_err(|err| SigningError::KeyStore(format!("sync {}: {err}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| SigningError::KeyStore(format!("chmod {}: {err}", path.display())))?;
    }
    Ok(())
}

/// Nodes `run.call` in the transmitted order; other events do not become checks.
pub fn chain(events: &[Event]) -> Result<Vec<ReceiptV1>, ReceiptError> {
    let mut prev = genesis_hash();
    let mut receipts = Vec::new();
    for event in events.iter().filter(|event| event.event_type == CALL_EVENT) {
        let receipt = ReceiptV1::from_event_with_prev(event, &prev)?;
        prev = receipt.hash.clone();
        receipts.push(receipt);
    }
    Ok(receipts)
}

pub fn chain_tail(receipts: &[ReceiptV1]) -> String {
    match receipts.last() {
        Some(receipt) => receipt.hash.clone(),
        None => genesis_hash(),
    }
}

/// Clean chain verification with anchor.
pub fn verify_chain(
    receipts: &[ReceiptV1],
    receipt_count: u64,
    expected_tail: &str,
) -> Result<(), VerifyError> {
    if receipts.is_empty() {
        return Err(VerifyError::Empty);
    }
    if receipts.len() as u64 != receipt_count {
        return Err(VerifyError::Count {
            expected: receipt_count,
            actual: receipts.len() as u64,
        });
    }
    for (index, receipt) in receipts.iter().enumerate() {
        let prev = receipt.prev.as_str();
        if prev.trim().is_empty() || prev == "null" {
            return Err(VerifyError::InvalidPrev { index });
        }
        let expected_prev = if index == 0 {
            GENESIS_PREV
        } else {
            receipts[index - 1].hash.as_str()
        };
        if prev != expected_prev {
            return Err(if index == 0 {
                VerifyError::GenesisPrev {
                    index,
                    expected: GENESIS_PREV.to_owned(),
                    actual: prev.to_owned(),
                }
            } else {
                VerifyError::BrokenLink {
                    index,
                    expected: expected_prev.to_owned(),
                    actual: prev.to_owned(),
                }
            });
        }
        let expected_hash = hash_receipt(receipt);
        if receipt.hash != expected_hash {
            return Err(VerifyError::InvalidHash {
                index,
                expected: expected_hash,
                actual: receipt.hash.clone(),
            });
        }
    }
    let actual = chain_tail(receipts);
    if actual != expected_tail {
        return Err(VerifyError::Tail {
            expected: expected_tail.to_owned(),
            actual,
        });
    }
    Ok(())
}

/// Write the anchor `run.chain` after `run.call`. Retrying anchor — error.
pub async fn write_anchor(store: &SqliteStore, task_id: &str) -> Result<(), String> {
    let events = store
        .list_by_task(task_id)
        .await
        .map_err(|err| format!("read receipts for `{task_id}`: {err}"))?;
    if events.iter().any(|event| event.event_type == CHAIN_EVENT) {
        return Err(VerifyError::MultipleAnchors.to_string());
    }
    let receipts = chain(&events).map_err(|err| format!("receipt chain: {err}"))?;
    let last = match receipts.last() {
        Some(last) => last,
        None => return Err(format!("no run.call receipt written for `{task_id}`")),
    };
    let mut payload = BTreeMap::new();
    payload.insert("task_id".to_owned(), task_id.to_owned());
    payload.insert("version".to_owned(), last.version.clone());
    payload.insert("receipt_count".to_owned(), receipts.len().to_string());
    payload.insert("chain_tail".to_owned(), last.hash.clone());
    let event = Event {
        id: format!("{task_id}-chain"),
        source: EventSource::System,
        event_type: CHAIN_EVENT.to_owned(),
        actor: "system".to_owned(),
        workspace: last.workspace.clone(),
        risk: EventRisk::NotApplicable,
        payload,
        ts: last.ts.clone(),
    };
    store
        .append(event)
        .await
        .map_err(|err| format!("run.chain not written: {err}"))
}

/// Check the saved chain without going online (legacy lenient mode).
pub async fn verify_path(path: &Path, task_id: &str) -> Result<VerifyReport, String> {
    verify_path_with_mode(path, task_id, VerifyMode::Lenient).await
}

/// Verify a stored chain in the requested signature mode.
pub async fn verify_path_with_mode(
    path: &Path,
    task_id: &str,
    mode: VerifyMode,
) -> Result<VerifyReport, String> {
    let store = SqliteStore::open(path).map_err(|err| format!("open store: {err}"))?;
    let events = store
        .list_by_task(task_id)
        .await
        .map_err(|err| format!("read receipts for `{task_id}`: {err}"))?;
    Ok(verify_events(task_id, &events, None, mode))
}

/// Export a verified chain as a portable JSON bundle, optionally embedding a
/// workspace snapshot taken from `workspace_root`.
pub async fn export_path_with_workspace(
    store_path: &Path,
    task_id: &str,
    out: &Path,
    workspace_root: Option<&Path>,
) -> Result<ExportReport, String> {
    let store = SqliteStore::open(store_path).map_err(|err| format!("open store: {err}"))?;
    let events = store
        .list_by_task(task_id)
        .await
        .map_err(|err| format!("read receipts for `{task_id}`: {err}"))?;
    let report = verify_events(task_id, &events, None, VerifyMode::Lenient);
    if !report.is_verified() {
        return Err(format!(
            "VerifyFailed: {}",
            report.reason.as_deref().unwrap_or("unknown")
        ));
    }
    let kept: Vec<Event> = events
        .into_iter()
        .filter(|event| {
            [
                CALL_EVENT,
                CHAIN_EVENT,
                crate::runner::POLICY_CHECKPOINT_EVENT,
            ]
            .contains(&event.event_type.as_str())
        })
        .collect();
    let policy = Policy::embedded().map_err(|err| format!("policy_unavailable: {err}"))?;
    let bundled_policy = BundledPolicy {
        id: policy.policy_id.clone(),
        version: policy.version,
        digest: policy.digest.clone(),
        source: BUNDLED_POLICY_SOURCE.to_owned(),
    };
    let anchor = kept
        .iter()
        .find(|event| event.event_type == CHAIN_EVENT)
        .ok_or_else(|| "bundle_snapshot_missing: no run.chain event exported".to_owned())?;
    let snapshots = vec![anchor.id.clone()];
    let verify_command = format!("stellwerk verify --bundle {}", out.display());
    let readme = format!(
        "Stellwerk portable receipt bundle\n\nTask: {task_id}\nReceipts: {}\n\
         Chain tail: {}\n\nVerify offline, without the original SQLite store:\n\n\
         \x20   {verify_command}\n\nThe bundle carries a self-describing manifest, the policy \
         source that authorised the calls, and the run.chain snapshot reference. Verify \
         recomputes the event hash chain and the manifest hashes; a missing or modified file \
         is a failure (exit 5).\n",
        report.receipt_count, report.chain_tail
    );
    let workspace_snapshot = workspace_root
        .map(create_snapshot)
        .transpose()
        .map_err(|err| format!("workspace_snapshot: {err}"))?;
    let workspace_snapshot_sha256 = workspace_snapshot.as_ref().map(json_sha256).transpose()?;
    let events_sha256 = json_sha256(&kept)?;
    let policy_sha256 = sha256_hex(bundled_policy.source.as_bytes());
    let content = (
        RECEIPT_BUNDLE_VERSION,
        task_id,
        &bundled_policy,
        &snapshots,
        &readme,
        &kept,
    );
    let content_hash = json_sha256(&content)?;
    let manifest = BundleManifest {
        version: RECEIPT_BUNDLE_MANIFEST_VERSION.to_owned(),
        task_id: task_id.to_owned(),
        receipt_count: report.receipt_count,
        event_count: kept.len(),
        chain_tail: report.chain_tail.clone(),
        events_sha256,
        policy_sha256,
        content_sha256: content_hash,
        verify_command: verify_command.clone(),
        workspace_snapshot_sha256,
    };
    let bundle = ReceiptBundle {
        version: RECEIPT_BUNDLE_VERSION.to_owned(),
        task_id: task_id.to_owned(),
        events: kept,
        manifest: Some(manifest),
        policy: Some(bundled_policy),
        snapshots,
        readme: Some(readme),
        workspace_snapshot,
    };
    if let Some(parent) = out.parent().filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|err| format!("create export directory `{}`: {err}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(&bundle)
        .map_err(|err| format!("serialize receipt bundle: {err}"))?;
    fs::write(out, text)
        .map_err(|err| format!("write receipt bundle `{}`: {err}", out.display()))?;
    Ok(ExportReport {
        task_id: task_id.to_owned(),
        receipt_count: report.receipt_count,
        chain_tail: report.chain_tail,
        path: out.display().to_string(),
    })
}

pub async fn export_path(
    store_path: &Path,
    task_id: &str,
    out: &Path,
) -> Result<ExportReport, String> {
    export_path_with_workspace(store_path, task_id, out, None).await
}

/// Verify a bundle produced by [`export_path`]. Read and parse errors are
/// `failed` reports too (the CLI maps them to exit 5), so a missing or malformed
/// file cannot be confused with a successful verification or an argument error.
pub fn verify_bundle_path(
    path: &Path,
    expected_task: Option<&str>,
) -> Result<VerifyReport, String> {
    verify_bundle_path_with_mode(path, expected_task, VerifyMode::Lenient)
}

/// Verify a bundle with an explicit signature policy.
pub fn verify_bundle_path_with_mode(
    path: &Path,
    expected_task: Option<&str>,
    mode: VerifyMode,
) -> Result<VerifyReport, String> {
    let task = expected_task.unwrap_or_default();
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => return Ok(bundle_failure(task, format!("bundle_unreadable: {err}"))),
    };
    let bundle: ReceiptBundle = match serde_json::from_slice(&bytes) {
        Ok(bundle) => bundle,
        Err(err) => return Ok(bundle_failure(task, format!("bundle_unreadable: {err}"))),
    };
    if bundle.version != RECEIPT_BUNDLE_VERSION {
        return Ok(bundle_failure(
            &bundle.task_id,
            format!("bundle_version: {}", bundle.version),
        ));
    }
    if let Some(expected) = expected_task.filter(|expected| bundle.task_id != *expected) {
        return Ok(bundle_failure(
            &bundle.task_id,
            format!("bundle_task_mismatch: {expected}"),
        ));
    }
    if let Some(event) = bundle.events.iter().find(|event| {
        event.payload.get("task_id").map(String::as_str) != Some(bundle.task_id.as_str())
    }) {
        return Ok(bundle_failure(
            &bundle.task_id,
            format!("bundle_task_mismatch: {}", event.id),
        ));
    }
    let resolved = match &bundle.policy {
        Some(policy) => match policy_manifest(policy) {
            Ok(manifest) => Some(manifest),
            Err(reason) => return Ok(bundle_failure(&bundle.task_id, reason)),
        },
        None if bundle.manifest.is_some() => {
            return Ok(bundle_failure(&bundle.task_id, "bundle_policy_missing"))
        }
        None => None,
    };
    let report = verify_events(&bundle.task_id, &bundle.events, resolved, mode);
    if !report.is_verified() {
        return Ok(report);
    }
    match validate_manifest(&bundle, &report) {
        Ok(()) => Ok(report),
        Err(reason) => Ok(VerifyReport::failed(
            &bundle.task_id,
            report.receipt_count,
            report.chain_tail,
            reason,
        )),
    }
}

fn bundle_failure(task_id: &str, reason: impl Into<String>) -> VerifyReport {
    VerifyReport::failed(task_id, 0, genesis_hash(), reason.into())
}

fn verify_events(
    task_id: &str,
    events: &[Event],
    policy: Option<Policy>,
    mode: VerifyMode,
) -> VerifyReport {
    let receipts = match chain(events) {
        Ok(receipts) => receipts,
        Err(err) => {
            return VerifyReport::failed(task_id, 0, genesis_hash(), format!("invalid: {err}"))
        }
    };
    let count = receipts.len() as u64;
    let tail = chain_tail(&receipts);
    if receipts.is_empty() {
        return VerifyReport::failed(task_id, count, tail, VerifyError::Empty.to_string());
    }
    let unsigned_records = match verify_event_signatures(events, &receipts, mode) {
        Ok(records) => records,
        Err(reason) => return VerifyReport::failed(task_id, count, tail, reason),
    };
    let anchors: Vec<&Event> = events
        .iter()
        .filter(|event| event.event_type == CHAIN_EVENT)
        .collect();
    if anchors.is_empty() {
        return VerifyReport::failed(task_id, count, tail, VerifyError::Unanchored.to_string());
    }
    if anchors.len() > 1 {
        return VerifyReport::failed(
            task_id,
            count,
            tail,
            VerifyError::MultipleAnchors.to_string(),
        );
    }
    let anchor = anchors[0];
    let expected_count = match anchor
        .payload
        .get("receipt_count")
        .and_then(|value| value.parse::<u64>().ok())
    {
        Some(value) => value,
        None => {
            return VerifyReport::failed(
                task_id,
                count,
                tail,
                VerifyError::InvalidAnchor("receipt_count".to_owned()).to_string(),
            )
        }
    };
    let expected_tail = match anchor.payload.get("chain_tail") {
        Some(value) if !value.is_empty() => value.as_str(),
        _ => {
            return VerifyReport::failed(
                task_id,
                count,
                tail,
                VerifyError::InvalidAnchor("chain_tail".to_owned()).to_string(),
            )
        }
    };
    if let Err(err) = verify_chain(&receipts, expected_count, expected_tail) {
        return VerifyReport::failed(task_id, count, tail, err.to_string());
    }
    if let Err(err) = verify_policy(events, &receipts, policy) {
        return VerifyReport::failed(task_id, count, tail, err);
    }
    VerifyReport::verified(task_id, count, tail, unsigned_records)
}

/// Check signatures for every `run.call` event, pairing each event with its
/// recomputed receipt. Lenient mode reports unsigned records; a signature that
/// is present must still verify against the trusted keyset.
fn verify_event_signatures(
    events: &[Event],
    receipts: &[ReceiptV1],
    mode: VerifyMode,
) -> Result<Vec<String>, String> {
    let mut unsigned = Vec::new();
    for (event, receipt) in events
        .iter()
        .filter(|event| event.event_type == CALL_EVENT)
        .zip(receipts.iter())
    {
        let signature = event_signature(event)?;
        let kid = event.payload.get(KID_FIELD).map(String::as_str);
        match (signature, kid) {
            (None, None) => match mode {
                VerifyMode::Strict => {
                    return Err(format!("unsigned: record={} has no signature", event.id))
                }
                VerifyMode::Lenient => unsigned.push(event.id.clone()),
            },
            (Some(_), None) => {
                return Err(format!(
                    "signature_incomplete: record={} has signature but no kid",
                    event.id
                ))
            }
            (None, Some(kid)) => {
                return Err(format!(
                    "signature_incomplete: record={} has kid={kid} but no signature",
                    event.id
                ))
            }
            (Some(signature), Some(kid)) => {
                let keys = TrustedKeyStore::default_location()
                    .map_err(|err| format!("keystore: {err}: record={}", event.id))?;
                let key = keys
                    .load(kid)
                    .map_err(|err| format!("{err}: record={}", event.id))?;
                signature
                    .verify(receipt, &key)
                    .map_err(|_| format!("bad_signature: record={} kid={kid}", event.id))?;
            }
        }
    }
    Ok(unsigned)
}

/// V2 receipts are only complete if every `rule_id` resolves in the policy
/// checkpoint written before the first call. V1 receipts predate policy identity
/// and remain integrity-only; they are not silently upgraded.
fn verify_policy(
    events: &[Event],
    receipts: &[ReceiptV1],
    policy: Option<Policy>,
) -> Result<(), String> {
    if !receipts
        .iter()
        .any(|receipt| receipt.version == RECEIPT_VERSION_V2)
    {
        return Ok(());
    }
    let manifest = match policy {
        Some(manifest) => manifest,
        None => Policy::parse(BUNDLED_POLICY_SOURCE)
            .map_err(|err| format!("policy_unavailable: {err}"))?,
    };
    let checkpoints: Vec<&Event> = events
        .iter()
        .filter(|event| event.event_type == crate::runner::POLICY_CHECKPOINT_EVENT)
        .collect();
    let checkpoint = match checkpoints.as_slice() {
        [] => return Err("policy_unanchored: no policy.checkpoint before v2 receipts".to_owned()),
        [checkpoint] => *checkpoint,
        _ => return Err("policy_multiple_checkpoints: more than one policy.checkpoint".to_owned()),
    };
    let field = |name: &'static str| {
        checkpoint
            .payload
            .get(name)
            .filter(|value| !value.is_empty())
            .map(String::as_str)
            .ok_or_else(|| format!("policy_checkpoint_missing: {name}"))
    };
    let policy_id = field("policy_id")?;
    let policy_version = field("policy_version")?;
    let policy_digest = field("policy_digest")?;
    if manifest.policy_id != policy_id {
        return Err(format!(
            "policy_id_mismatch: checkpoint `{policy_id}`, policy `{}`",
            manifest.policy_id
        ));
    }
    if manifest.version.to_string() != policy_version {
        return Err(format!(
            "policy_version_mismatch: checkpoint `{policy_version}`, policy `{}`",
            manifest.version
        ));
    }
    if manifest.digest != policy_digest {
        return Err("policy_digest_mismatch: checkpoint does not describe policy.toml".to_owned());
    }

    for receipt in receipts {
        if receipt.version != RECEIPT_VERSION_V2 {
            continue;
        }
        let rule_id = receipt
            .rule_id
            .as_deref()
            .ok_or_else(|| "rule_missing: v2 receipt has no rule_id".to_owned())?;
        let rule = manifest
            .resolve_id(rule_id)
            .ok_or_else(|| format!("rule_unknown: `{rule_id}` is not in the checkpoint"))?;
        if receipt.policy_id.as_deref() != Some(policy_id)
            || receipt.policy_version.as_deref() != Some(policy_version)
            || receipt.policy_digest.as_deref() != Some(policy_digest)
        {
            return Err(format!(
                "receipt_policy_mismatch: `{}` does not match the checkpoint",
                receipt.call_id
            ));
        }
        if receipt.reason_code.as_deref() != Some(rule.reason_code.as_str()) {
            return Err(format!(
                "reason_code_mismatch: `{rule_id}` is `{}`, receipt has {:?}",
                rule.reason_code, receipt.reason_code
            ));
        }
    }
    Ok(())
}

fn policy_manifest(policy: &BundledPolicy) -> Result<Policy, String> {
    let manifest =
        Policy::parse(&policy.source).map_err(|err| format!("bundle_policy_invalid: {err}"))?;
    if manifest.policy_id != policy.id
        || manifest.version != policy.version
        || manifest.digest != policy.digest
    {
        return Err("bundle_policy_identity_mismatch".to_owned());
    }
    Ok(manifest)
}

fn validate_manifest(bundle: &ReceiptBundle, report: &VerifyReport) -> Result<(), String> {
    let manifest = match &bundle.manifest {
        Some(manifest) => manifest,
        None => return Ok(()),
    };
    if manifest.version != RECEIPT_BUNDLE_MANIFEST_VERSION {
        return Err("manifest_version".to_owned());
    }
    if manifest.task_id != bundle.task_id {
        return Err("manifest_task_id_mismatch".to_owned());
    }
    if manifest.event_count != bundle.events.len() {
        return Err("manifest_event_count_mismatch".to_owned());
    }
    if !manifest
        .verify_command
        .contains("stellwerk verify --bundle")
    {
        return Err("manifest_verify_command_missing".to_owned());
    }
    if manifest.receipt_count != report.receipt_count || manifest.chain_tail != report.chain_tail {
        return Err("manifest_reported_mismatch".to_owned());
    }
    let policy = bundle.policy.as_ref().ok_or("bundle_policy_missing")?;
    let readme = bundle.readme.as_deref().ok_or("bundle_readme_missing")?;
    if bundle.snapshots.is_empty() {
        return Err("bundle_snapshot_missing".to_owned());
    }
    if manifest.events_sha256 != json_sha256(&bundle.events)? {
        return Err("manifest_events_sha256_mismatch".to_owned());
    }
    if manifest.policy_sha256 != sha256_hex(policy.source.as_bytes()) {
        return Err("manifest_policy_sha256_mismatch".to_owned());
    }
    for id in &bundle.snapshots {
        validate_snapshot_ref(id, &bundle.events)?;
    }
    let content = (
        &bundle.version,
        &bundle.task_id,
        policy,
        &bundle.snapshots,
        readme,
        &bundle.events,
    );
    if manifest.content_sha256 != json_sha256(&content)? {
        return Err("manifest_content_sha256_mismatch".to_owned());
    }
    match (
        &bundle.workspace_snapshot,
        &manifest.workspace_snapshot_sha256,
    ) {
        (None, None) => {}
        (Some(snapshot), Some(expected)) => {
            validate_snapshot(snapshot)
                .map_err(|err| format!("workspace_snapshot_invalid: {err}"))?;
            if *expected != json_sha256(snapshot)? {
                return Err("workspace_snapshot_sha256_mismatch".to_owned());
            }
        }
        _ => return Err("workspace_snapshot_host_presence_mismatch".to_owned()),
    }
    Ok(())
}

fn validate_snapshot_ref(id: &str, events: &[Event]) -> Result<(), String> {
    let event = events
        .iter()
        .find(|event| event.id == id)
        .ok_or("snapshot_event_missing")?;
    if event.event_type != CHAIN_EVENT {
        return Err("snapshot_event_type".to_owned());
    }
    Ok(())
}

fn json_sha256<T: serde::Serialize>(value: &T) -> Result<String, String> {
    let bytes =
        serde_json::to_vec(value).map_err(|err| format!("serialize bundle for hash: {err}"))?;
    Ok(sha256_hex(&bytes))
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn required<'a>(event: &'a Event, key: &'static str) -> Result<&'a str, ReceiptError> {
    match event.payload.get(key) {
        Some(value) if !value.is_empty() => Ok(value),
        Some(_) => Err(ReceiptError::InvalidField(key, "empty".to_owned())),
        None => Err(ReceiptError::MissingField(key)),
    }
}

fn required_text<'a>(value: &'a str, key: &'static str) -> Result<&'a str, ReceiptError> {
    if value.is_empty() {
        Err(ReceiptError::InvalidField(key, "empty".to_owned()))
    } else {
        Ok(value)
    }
}

fn encode_text(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u64).to_be_bytes());
    out.extend_from_slice(text.as_bytes());
}

fn encode_optional(out: &mut Vec<u8>, value: Option<&str>) {
    match value {
        Some(text) => {
            out.push(1u8);
            encode_text(out, text);
        }
        None => {
            out.push(0u8);
            out.extend_from_slice(&0u64.to_be_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn call(id: &str) -> Event {
        event(
            id,
            CALL_EVENT,
            &[
                ("task_id", "task-1"),
                ("tool", "read"),
                ("module", "fs"),
                ("status", "succeeded"),
                ("interactive", "false"),
                ("output_sha256", "abc"),
            ],
        )
    }

    #[test]
    fn receipt_optional_field_distinguishes_none_and_empty() {
        let mut absent = call("task-1-call-00000000");
        absent.payload.remove("output_sha256");
        let mut empty = call("task-1-call-00000000");
        empty
            .payload
            .insert("output_sha256".to_owned(), String::new());
        let a = ReceiptV1::from_event(&absent).expect("receipt");
        let b = ReceiptV1::from_event(&empty).expect("receipt");
        assert_ne!(a.hash, b.hash);
    }

    #[test]
    fn receipt_chain_links_prev_to_previous_hash() {
        let start = event("task-1-start", "run.start", &[("task_id", "task-1")]);
        let first = call("task-1-call-00000000");
        let second = call("task-1-call-00000001");
        let receipts = chain(&[start, first, second]).expect("chain");
        assert_eq!(receipts.len(), 2);
        assert_eq!(receipts[0].prev, genesis_hash());
        assert_eq!(receipts[1].prev, receipts[0].hash);
        assert_eq!(chain_tail(&receipts), receipts[1].hash);
    }

    #[test]
    fn receipt_missing_required_field_is_error() {
        let mut missing_status = call("task-1-call-00000000");
        missing_status.payload.remove("status");
        assert_eq!(
            ReceiptV1::from_event(&missing_status),
            Err(ReceiptError::MissingField("status"))
        );
        let mut missing_interactive = call("task-1-call-00000000");
        missing_interactive.payload.remove("interactive");
        assert_eq!(
            ReceiptV1::from_event(&missing_interactive),
            Err(ReceiptError::MissingField("interactive"))
        );
    }

    #[test]
    fn receipt_chain_ignores_other_event_types() {
        let start = event("task-1-start", "run.start", &[("task_id", "task-1")]);
        assert!(chain(&[start]).expect("chain").is_empty());
    }

    fn v2_call(id: &str, rule_id: &str) -> Event {
        let manifest = crate::runner::PolicyManifest::embedded().expect("embedded policy");
        event(
            id,
            CALL_EVENT,
            &[
                ("task_id", "task-1"),
                ("tool", "read"),
                ("module", "fs"),
                ("status", "succeeded"),
                ("interactive", "false"),
                ("output_sha256", "abc"),
                ("receipt_version", RECEIPT_VERSION_V2),
                ("policy_id", &manifest.policy_id),
                ("policy_version", &manifest.version.to_string()),
                ("policy_digest", &manifest.digest),
                ("rule_id", rule_id),
                ("reason_code", "read_only_local"),
            ],
        )
    }

    fn checkpoint() -> Event {
        let manifest = crate::runner::PolicyManifest::embedded().expect("embedded policy");
        event(
            "task-1-policy-checkpoint",
            crate::runner::POLICY_CHECKPOINT_EVENT,
            &[
                ("task_id", "task-1"),
                ("policy_id", &manifest.policy_id),
                ("policy_version", &manifest.version.to_string()),
                ("policy_digest", &manifest.digest),
            ],
        )
    }

    #[test]
    fn v2_receipt_rejects_missing_rule_id_at_write() {
        let mut missing = v2_call("task-1-call-00000000", "r0-allow");
        missing.payload.remove("rule_id");
        assert_eq!(
            ReceiptV1::from_event(&missing),
            Err(ReceiptError::MissingField("rule_id"))
        );
    }

    #[test]
    fn v2_hash_covers_rule_id() {
        let a =
            ReceiptV1::from_event(&v2_call("task-1-call-00000000", "r0-allow")).expect("receipt");
        let b =
            ReceiptV1::from_event(&v2_call("task-1-call-00000000", "r5-deny")).expect("receipt");
        assert_ne!(a.hash, b.hash);
    }

    #[test]
    fn verify_fails_when_rule_is_not_in_policy() {
        let events = vec![
            checkpoint(),
            v2_call("task-1-call-00000000", "not-in-policy"),
        ];
        let receipts = chain(&events).expect("chain");
        let err = verify_policy(&events, &receipts, None).expect_err("unknown rule");
        assert!(err.contains("rule_unknown"), "err={err}");
    }

    #[test]
    fn verify_catches_tampered_policy_version() {
        let mut bad_checkpoint = checkpoint();
        bad_checkpoint
            .payload
            .insert("policy_version".to_owned(), "999".to_owned());
        let events = vec![bad_checkpoint, v2_call("task-1-call-00000000", "r0-allow")];
        let receipts = chain(&events).expect("chain");
        let err = verify_policy(&events, &receipts, None).expect_err("tampered version");
        assert!(err.contains("policy_version_mismatch"), "err={err}");
    }

    #[test]
    fn verify_accepts_complete_v2_chain() {
        let events = vec![checkpoint(), v2_call("task-1-call-00000000", "r0-allow")];
        let receipts = chain(&events).expect("chain");
        verify_policy(&events, &receipts, None).expect("policy");
    }

    #[test]
    fn strict_single_record_chain_uses_fixed_genesis_and_verifies() {
        let receipts = chain(&[call("task-1-call-00000000")]).expect("chain");
        assert_eq!(receipts.len(), 1);
        assert_eq!(receipts[0].prev, GENESIS_PREV);
        assert_eq!(receipts[0].hash, hash_receipt(&receipts[0]));
        assert_eq!(verify_chain(&receipts, 1, &receipts[0].hash), Ok(()));
    }

    #[test]
    fn strict_chain_rejects_one_byte_flip_in_record_zero() {
        let mut receipts = chain(&[call("task-1-call-00000000")]).expect("chain");
        let mut flipped = receipts[0].prev.clone().into_bytes();
        flipped[0] = if flipped[0] == b'0' { b'1' } else { b'0' };
        receipts[0].prev = String::from_utf8(flipped).expect("hex ascii");
        assert!(matches!(
            verify_chain(&receipts, 1, &receipts[0].hash),
            Err(VerifyError::GenesisPrev { index: 0, .. })
        ));
        receipts[0].prev = GENESIS_PREV.to_owned();
        receipts[0].hash = "0".repeat(64);
        assert!(matches!(
            verify_chain(&receipts, 1, &"0".repeat(64)),
            Err(VerifyError::InvalidHash { index: 0, .. })
        ));
    }

    #[test]
    fn strict_chain_rejects_null_or_empty_prev() {
        for bad in ["", "null"] {
            let mut receipts = chain(&[call("task-1-call-00000000")]).expect("chain");
            receipts[0].prev = bad.to_owned();
            assert!(matches!(
                verify_chain(&receipts, 1, &receipts[0].hash),
                Err(VerifyError::InvalidPrev { index: 0 })
            ));
        }
    }
}
