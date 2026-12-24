//! B-02: detached Ed25519 signing and offline verification of receipts.
//!
//! The signature covers the canonical receipt payload — the same long-prefixed
//! encoding that feeds `hash_receipt` — not `serde_json` bytes, so an
//! independent verifier never depends on JSON key order or whitespace.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ring::signature::{UnparsedPublicKey, ED25519};
use stellwerk_task::receipt::{
    canonical_receipt_payload, hash_receipt, ReceiptSigningKey, ReceiptV1, SigningError,
};

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Per-test scratch directory. Unique per process/run so two checkouts running
/// the suite concurrently cannot collide on a fixed `/tmp` path.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock is after the Unix epoch")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "stellwerk-signing-{}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("create scratch directory");
        Self(path)
    }

    fn key_path(&self) -> PathBuf {
        self.0.join("receipt.ed25519.pk8")
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A complete v2 receipt whose `hash` is consistent with its fields.
fn receipt() -> ReceiptV1 {
    let mut receipt = ReceiptV1 {
        version: "stellwerk.receipt.v2".to_owned(),
        task_id: "task-sign".to_owned(),
        call_id: "task-sign-call-00000000".to_owned(),
        tool: "read".to_owned(),
        module: "fs".to_owned(),
        actor: "module".to_owned(),
        workspace: Some("/tmp/work".to_owned()),
        status: "succeeded".to_owned(),
        risk: Some("R0".to_owned()),
        interactive: false,
        output_sha256: Some("abc".to_owned()),
        reason: None,
        policy_id: Some("stellwerk-default".to_owned()),
        policy_version: Some("1".to_owned()),
        policy_digest: Some("00".repeat(32)),
        rule_id: Some("r0-local-read".to_owned()),
        reason_code: Some("read_no_effect".to_owned()),
        ts: "2026-12-12T00:00:00Z".to_owned(),
        prev: "11".repeat(32),
        hash: String::new(),
    };
    receipt.hash = hash_receipt(&receipt);
    receipt
}

#[test]
fn sign_verify_round_trip() {
    let dir = TempDir::new();
    let key = ReceiptSigningKey::generate(&dir.key_path()).expect("generate key");
    let receipt = receipt();

    let signature = key.sign(&receipt);
    signature
        .verify(&receipt, &key.public_key())
        .expect("a fresh signature verifies against its own key");
}

#[test]
fn tampered_field_is_bad_signature() {
    let dir = TempDir::new();
    let key = ReceiptSigningKey::generate(&dir.key_path()).expect("generate key");
    let receipt = receipt();
    let signature = key.sign(&receipt);

    // Tamper a field AND recompute the hash, so the hash check alone cannot
    // catch it: the signature must bind every field of the canonical payload.
    let mut tampered = receipt.clone();
    tampered.status = "failed".to_owned();
    tampered.hash = hash_receipt(&tampered);
    assert_eq!(
        signature.verify(&tampered, &key.public_key()),
        Err(SigningError::BadSignature),
        "a field changed after signing must not verify"
    );

    // A mutated hash alone is also a signature failure.
    let mut bad_hash = receipt.clone();
    bad_hash.hash = "00".repeat(32);
    assert_eq!(
        signature.verify(&bad_hash, &key.public_key()),
        Err(SigningError::BadSignature)
    );
}

#[test]
fn wrong_public_key_is_bad_signature() {
    let dir = TempDir::new();
    let signer = ReceiptSigningKey::generate(&dir.path().join("a.pk8")).expect("key a");
    let other = ReceiptSigningKey::generate(&dir.path().join("b.pk8")).expect("key b");
    let receipt = receipt();

    let signature = signer.sign(&receipt);
    assert_eq!(
        signature.verify(&receipt, &other.public_key()),
        Err(SigningError::BadSignature),
        "the wrong public key must not accept the signature"
    );
}

#[test]
fn missing_key_is_key_unavailable() {
    let dir = TempDir::new();
    let missing = dir.path().join("absent.pk8");
    let result = ReceiptSigningKey::load(&missing);
    assert!(
        matches!(result, Err(SigningError::KeyUnavailable(_))),
        "a missing key file is KeyUnavailable, not BadSignature: {result:?}"
    );
}

#[test]
fn invalid_pkcs8_is_a_distinct_error() {
    let dir = TempDir::new();
    let path = dir.path().join("garbage.pk8");
    std::fs::write(&path, b"not a pkcs8 document").expect("write garbage fixture");

    let result = ReceiptSigningKey::load(&path);
    assert!(
        matches!(result, Err(SigningError::InvalidKey(_))),
        "malformed PKCS#8 is InvalidKey, neither BadSignature nor KeyUnavailable: {result:?}"
    );
}

#[test]
fn generate_refuses_to_overwrite_an_existing_key() {
    let dir = TempDir::new();
    let path = dir.key_path();
    ReceiptSigningKey::generate(&path).expect("first generate");

    let second = ReceiptSigningKey::generate(&path);
    assert!(
        matches!(second, Err(SigningError::KeyStore(_))),
        "generate uses create_new and must not clobber an existing key: {second:?}"
    );
}

#[cfg(unix)]
#[test]
fn generated_key_file_is_0600() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new();
    let path = dir.key_path();
    let _key = ReceiptSigningKey::generate(&path).expect("generate key");

    let mode = std::fs::metadata(&path)
        .expect("key metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600, "private key file must be owner-only");
}

#[test]
fn signature_covers_canonical_payload_not_json() {
    let dir = TempDir::new();
    let key = ReceiptSigningKey::generate(&dir.key_path()).expect("generate key");
    let receipt = receipt();
    let signature = key.sign(&receipt);
    let public = key.public_key();

    let canonical = canonical_receipt_payload(&receipt);
    UnparsedPublicKey::new(&ED25519, public.as_bytes())
        .verify(&canonical, signature.as_bytes())
        .expect("the signature is over the canonical payload");

    let json = serde_json::to_vec(&receipt).expect("serialize receipt");
    assert_ne!(canonical, json, "canonical encoding is not serde_json");
    assert!(
        UnparsedPublicKey::new(&ED25519, public.as_bytes())
            .verify(&json, signature.as_bytes())
            .is_err(),
        "the JSON form is not what was signed"
    );
}
