//! E-01: signed fleet enrollment, rejection states, and capability absence.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ring::rand::SystemRandom;
use ring::signature::Ed25519KeyPair;
use stellwerk_task::fleet::public_key_hex;
use stellwerk_task::fleet::sign_enrollment;
use stellwerk_task::fleet::{
    self, capability_state, CapabilityState, EnrollmentError, EnrollmentRecord, FleetStore,
    SignedEnrollment,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "stellwerk-fleet-enroll-{}-{tag}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch");
        Self(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("fleet.db")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn key_pair() -> (Vec<u8>, String) {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
        .expect("generate key")
        .as_ref()
        .to_vec();
    let public = public_key_hex(&pkcs8).expect("derive public key");
    (pkcs8, public)
}

fn record(public: &str, expires_at_unix: u64) -> EnrollmentRecord {
    EnrollmentRecord {
        member_id: "member-1".to_owned(),
        identity: "worker-a".to_owned(),
        capabilities: BTreeSet::from(["repo.write".to_owned(), "run".to_owned()]),
        public_key: public.to_owned(),
        expires_at_unix,
    }
}

fn signed(record: EnrollmentRecord, pkcs8: &[u8]) -> SignedEnrollment {
    let signature = sign_enrollment(&record, pkcs8).expect("sign enrollment");
    SignedEnrollment {
        record,
        signature: Some(signature),
    }
}

#[test]
fn signed_member_enrolls_persists_lists_and_missing_capability_is_unclassified() {
    let scratch = Scratch::new("happy");
    let store = FleetStore::open(&scratch.db()).expect("open fleet store");
    let (pkcs8, public) = key_pair();
    let valid = signed(record(&public, 10_000), &pkcs8);

    let enrolled = store.enroll(&valid, 500).expect("signed member enrolls");
    assert_eq!(enrolled.record.identity, "worker-a");
    assert_eq!(
        enrolled.signature.as_str(),
        valid.signature.as_deref().expect("signature")
    );
    assert_eq!(
        capability_state(&enrolled, "repo.write"),
        CapabilityState::Allowed
    );
    assert_eq!(
        capability_state(&enrolled, "deploy"),
        CapabilityState::Unclassified {
            capability: "deploy".to_owned()
        },
        "a missing capability must not be allowed"
    );

    let listed = store.list().expect("list members");
    assert_eq!(listed, vec![enrolled]);
    assert_eq!(
        capability_state(&listed[0], "run"),
        CapabilityState::Allowed
    );
    assert_eq!(
        capability_state(&listed[0], "admin"),
        CapabilityState::Unclassified {
            capability: "admin".to_owned()
        }
    );
    assert_eq!(fleet::public_key_hex(&pkcs8).expect("public hex"), public);
}

#[test]
fn unsigned_expired_and_tampered_enrollments_are_rejected() {
    let scratch = Scratch::new("reject");
    let store = FleetStore::open(&scratch.db()).expect("open fleet store");
    let (pkcs8, public) = key_pair();

    let unsigned = SignedEnrollment {
        record: record(&public, 10_000),
        signature: None,
    };
    assert!(matches!(
        store.enroll(&unsigned, 500),
        Err(EnrollmentError::Unsigned)
    ));

    let expired_record = EnrollmentRecord {
        member_id: "member-expired".to_owned(),
        ..record(&public, 400)
    };
    let expired = signed(expired_record, &pkcs8);
    assert!(matches!(
        store.enroll(&expired, 400),
        Err(EnrollmentError::Expired {
            expires_at_unix: 400
        })
    ));

    let mut tampered = signed(record(&public, 10_000), &pkcs8);
    tampered.record.member_id = "member-forged".to_owned();
    assert!(matches!(
        store.enroll(&tampered, 500),
        Err(EnrollmentError::BadSignature)
    ));
    assert!(
        store.list().expect("list").is_empty(),
        "no refused row persists"
    );
}
