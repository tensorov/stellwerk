//! RED specification: `RiskClass::required_level` — Risk table.
//!
//! `RiskClass::required_level` announced `todo!()`**Invariants:**
//!   * R0 → L0Local, R1 → L2Contributor, R2 → L3Maintainer,
//!     R3 → L5Owner (ADR-0002), R4 → L5Owner, R5 → L5Owner;
//!   * The ladder does not descend: R0 < R1 < R2 ≤ R3 == R4 == R5;
//!   * R3, R4, and R5 require L5Owner.

use stellwerk_core::contract::{PolicyLevel, RiskClass};

const RISK_LADDER: [(RiskClass, PolicyLevel); 6] = [
    (RiskClass::R0, PolicyLevel::L0Local),
    (RiskClass::R1, PolicyLevel::L2Contributor),
    (RiskClass::R2, PolicyLevel::L3Maintainer),
    (RiskClass::R3, PolicyLevel::L5Owner),
    (RiskClass::R4, PolicyLevel::L5Owner),
    (RiskClass::R5, PolicyLevel::L5Owner),
];

#[test]
fn r0_requires_local_only() {
    assert_eq!(RiskClass::R0.required_level(), PolicyLevel::L0Local);
}

#[test]
fn r1_requires_contributor() {
    assert_eq!(RiskClass::R1.required_level(), PolicyLevel::L2Contributor);
}

#[test]
fn r2_requires_maintainer() {
    assert_eq!(RiskClass::R2.required_level(), PolicyLevel::L3Maintainer);
}

/// R3 — access to secrets: irreversible, so only the owner (ADR-0002).
#[test]
fn r3_requires_owner() {
    assert_eq!(RiskClass::R3.required_level(), PolicyLevel::L5Owner);
}

#[test]
fn r4_requires_owner() {
    assert_eq!(RiskClass::R4.required_level(), PolicyLevel::L5Owner);
}

#[test]
fn r5_requires_owner() {
    assert_eq!(RiskClass::R5.required_level(), PolicyLevel::L5Owner);
}

/// The ladder required_level does not descend as risk grows.
#[test]
fn required_level_monotonic() {
    for pair in RISK_LADDER.windows(2) {
        let (rc_a, lvl_a) = pair[0];
        let (rc_b, lvl_b) = pair[1];
        assert!(
            lvl_a <= lvl_b,
            "{rc_a:?} → {lvl_a:?} Should be ≤ {rc_b:?} → {lvl_b:?}"
        );
    }
}

/// R4 and R5 are absolute Deny: require L5Owner.
#[test]
fn r4_r5_require_owner() {
    assert_eq!(RiskClass::R4.required_level(), PolicyLevel::L5Owner);
    assert_eq!(RiskClass::R5.required_level(), PolicyLevel::L5Owner);
}
