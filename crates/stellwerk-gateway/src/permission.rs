//! Permission decisions for the gateway.
//!
//! `permission_for` accepts `ToolRisk` and returns `Permission` through
//! predicates of the contract. Own copy of the rules is prohibited.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use stellwerk_core::contract::RiskClass;

// ═══════════════════════════════════════════════════════════════════════════
// Permission
// ═══════════════════════════════════════════════════════════════════════════

/// Verdict of the gateway for the tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    /// Allowed without questions.
    Allow,
    /// Ask a person.
    Ask,
    /// Prohibited.
    Deny,
}

// ═══════════════════════════════════════════════════════════════════════════
// ToolRisk
// ═══════════════════════════════════════════════════════════════════════════

/// Tool risk class known to the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolRisk {
    /// Risk is known and defined by the contract.
    Classified(RiskClass),
    /// Risk is not defined (unknown tool).
    Unclassified,
}

// ═══════════════════════════════════════════════════════════════════════════
// PermissionError
// ═══════════════════════════════════════════════════════════════════════════

/// Error in resolution.
#[derive(Debug, Error)]
pub enum PermissionError {
    /// Risk class is in the contract, but is missing in `RISK_PERMISSION`.
    ///
    /// This is a defect of the crate, not a condition of the domain. Silent `Deny`
    /// here would be not caution, but hiding a hole: by status it
    /// is indistinguishable from an aware refusal.
    #[error("risk {risk:?} is missing from the RISK_PERMISSION table")]
    TableIncomplete { risk: RiskClass },
}

/// Table «risk class → verdict». The only source of truth in the crate:
/// they are read and `permission_for`, and the future completeness test.
///
/// Levels here are intentionally NOT duplicated: the level column lives in the contract
/// (`RiskClass::required_level`, ADR-0002). Its own copy of levels in gateway would be
/// a second source of truth of exactly that class which crate exists to
/// remove.
pub const RISK_PERMISSION: [(RiskClass, Permission); 6] = [
    (RiskClass::R0, Permission::Allow),
    (RiskClass::R1, Permission::Allow),
    (RiskClass::R2, Permission::Ask),
    (RiskClass::R3, Permission::Ask),
    // V1: R4 — this is L5Owner + Ask on ONE action. Branch «L4Admin and below →
    // Deny» here is not expressed:  `permission_for` there is no parameter «level
    // session». See FINDING about packet-02.
    (RiskClass::R4, Permission::Ask),
    // V1: R5 — unconditional Deny at any level, including L5Owner. Owner
    // makes `push --force` by hand, not through an agent.
    (RiskClass::R5, Permission::Deny),
];

// ═══════════════════════════════════════════════════════════════════════════
// permission_for
// ═══════════════════════════════════════════════════════════════════════════

/// Define the permission for the tool based on its risk.
pub fn permission_for(risk: ToolRisk) -> Result<Permission, PermissionError> {
    match risk {
        // V2: absence of data - a separate state, not R0. Here it is always
        // `Deny`: Ask with `Unclassified` allowed only in an interactive session
        // L5Owner, and there is no indicator of interactivity for this function. Choose Ask
        // by default would allow what no one has spoken about.
        ToolRisk::Unclassified => Ok(Permission::Deny),
        ToolRisk::Classified(class) => permission_for_class(class),
    }
}

fn lookup(risk: RiskClass) -> Result<Permission, PermissionError> {
    RISK_PERMISSION
        .iter()
        .find(|(k, _)| *k == risk)
        .map(|(_, verdict)| *verdict)
        .ok_or(PermissionError::TableIncomplete { risk })
}

fn permission_for_class(class: RiskClass) -> Result<Permission, PermissionError> {
    // Complete match: the appearance of R7 will cause the compiler to require a solution
    // here. Branches must remain delegating (`R0 => lookup(R0)`), and not
    // identical: folded into `class` clippy fairly will call them redundant, and
    // next `clippy --fix` erases match together with this guarantee.
    match class {
        RiskClass::R0 => lookup(RiskClass::R0),
        RiskClass::R1 => lookup(RiskClass::R1),
        RiskClass::R2 => lookup(RiskClass::R2),
        RiskClass::R3 => lookup(RiskClass::R3),
        RiskClass::R4 => lookup(RiskClass::R4),
        RiskClass::R5 => lookup(RiskClass::R5),
    }
}
