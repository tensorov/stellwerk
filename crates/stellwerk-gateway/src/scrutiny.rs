//! Deterministic L0–L4 scrutiny ladder (D-03).
//!
//! `scrutinize` is a pure function of policy risk, caller policy level, and
//! evidence state. Every `(risk, level)` pair is a cell in the explicit
//! constant matrix. Unknown inputs are `Unclassified`; no branch defaults to
//! `Allow` or to `R0`.
//!
//! Evidence only increases scrutiny: `Verified` keeps the matrix rung,
//! `Unverified` never allows, `Refuted` always denies, and an unknown evidence
//! state is `Unclassified`. A rendered decision names the deciding rule and
//! the policy digest.

use sha2::{Digest, Sha256};

use crate::permission::{Permission, ToolRisk};
use stellwerk_core::contract::{PolicyLevel, RiskClass};
use RiskClass::{R0, R1, R2, R3, R4, R5};

pub const POLICY_ID: &str = "stellwerk-scrutiny-ladder";
pub const POLICY_VERSION: u64 = 1;

const RISKS: [RiskClass; 6] = [R0, R1, R2, R3, R4, R5];
const LEVELS: [PolicyLevel; 6] = [
    PolicyLevel::L0Local,
    PolicyLevel::L1SharedRead,
    PolicyLevel::L2Contributor,
    PolicyLevel::L3Maintainer,
    PolicyLevel::L4Admin,
    PolicyLevel::L5Owner,
];

/// Evidence state as seen by the ladder; absence is explicit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceState {
    Verified,
    Unverified,
    Refuted,
    Unclassified,
}

/// Caller policy level, with an explicit unknown variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallerLevel {
    Known(PolicyLevel),
    Unclassified,
}

/// Rungs L0 (least scrutiny) through L4 (deny).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrutinyLevel {
    L0,
    L1,
    L2,
    L3,
    L4,
}

use ScrutinyLevel::{L0, L1, L2, L3, L4};

/// Final verdict; unknown is a distinct state, not a permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrutinyVerdict {
    Classified(Permission),
    Unclassified,
}

/// Decision with rule identity, digest, rung, and explanation present.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrutinyDecision {
    pub verdict: ScrutinyVerdict,
    pub level: Option<ScrutinyLevel>,
    pub rule_id: &'static str,
    pub policy_digest: String,
    pub explanation: String,
}

impl ScrutinyDecision {
    /// Render the decision naming the rule id and policy digest that decided it.
    pub fn render(&self) -> String {
        format!(
            "policy_id={POLICY_ID} policy_version={POLICY_VERSION} policy_digest={} rule_id={} verdict={:?} level={:?} explanation={}",
            self.policy_digest, self.rule_id, self.verdict, self.level, self.explanation
        )
    }
}

const LADDER: [[ScrutinyLevel; 6]; 6] = [
    [L0, L0, L0, L0, L0, L0],
    [L4, L4, L1, L1, L1, L1],
    [L4, L4, L4, L2, L2, L2],
    [L4, L4, L4, L4, L4, L3],
    [L4, L4, L4, L4, L4, L3],
    [L4, L4, L4, L4, L4, L4],
];

fn rung_verdict(rung: ScrutinyLevel) -> ScrutinyVerdict {
    ScrutinyVerdict::Classified(match rung {
        L0 | L1 => Permission::Allow,
        L2 | L3 => Permission::Ask,
        L4 => Permission::Deny,
    })
}

fn rule_id(risk: RiskClass, rung: ScrutinyLevel) -> &'static str {
    match rung {
        L0 => "scrutiny-r0-allow",
        L1 => "scrutiny-r1-allow",
        L2 => "scrutiny-r2-ask",
        L3 if risk == R3 => "scrutiny-r3-ask",
        L3 => "scrutiny-r4-ask",
        L4 if risk == R5 => "scrutiny-r5-deny",
        L4 => "scrutiny-below-required-level",
    }
}

fn explanation(risk: RiskClass, level: PolicyLevel, rung: ScrutinyLevel) -> String {
    if rung != L4 {
        return format!("{risk:?} at {level:?}: explicit ladder rung {rung:?}");
    }
    if risk == R5 {
        "R5 irreversible destruction is denied at every level".to_owned()
    } else {
        format!(
            "{risk:?} requires {:?}, caller is {level:?}",
            risk.required_level()
        )
    }
}

fn decision(
    rule_id: &'static str,
    level: Option<ScrutinyLevel>,
    verdict: ScrutinyVerdict,
    explanation: String,
) -> ScrutinyDecision {
    ScrutinyDecision {
        verdict,
        level,
        rule_id,
        policy_digest: policy_digest(),
        explanation,
    }
}

/// Evaluate the ladder without side effects or defaults.
pub fn scrutinize(
    risk: ToolRisk,
    caller: CallerLevel,
    evidence: EvidenceState,
) -> ScrutinyDecision {
    let class = match risk {
        ToolRisk::Unclassified => {
            return decision(
                "scrutiny-risk-unclassified",
                None,
                ScrutinyVerdict::Unclassified,
                "risk is unclassified; no rule can decide".to_owned(),
            );
        }
        ToolRisk::Classified(class) => class,
    };
    let level = match caller {
        CallerLevel::Unclassified => {
            return decision(
                "scrutiny-level-unclassified",
                None,
                ScrutinyVerdict::Unclassified,
                "caller level is unclassified; not L0Local".to_owned(),
            );
        }
        CallerLevel::Known(level) => level,
    };
    let rung = LADDER[class as usize][level as usize];
    let reason = explanation(class, level, rung);
    let base_rule = rule_id(class, rung);
    match evidence {
        EvidenceState::Verified => decision(base_rule, Some(rung), rung_verdict(rung), reason),
        EvidenceState::Unverified => match rung {
            L0 | L1 => decision(
                "scrutiny-evidence-unverified",
                Some(if rung == L0 { L2 } else { L3 }),
                ScrutinyVerdict::Classified(Permission::Ask),
                format!("{reason}; unverified evidence escalates allow to ask"),
            ),
            L2 | L3 => decision(
                "scrutiny-evidence-unverified",
                Some(L3),
                ScrutinyVerdict::Classified(Permission::Ask),
                format!("{reason}; unverified evidence keeps ask at L3"),
            ),
            L4 => decision(base_rule, Some(L4), rung_verdict(L4), reason),
        },
        EvidenceState::Refuted => decision(
            "scrutiny-evidence-refuted",
            Some(L4),
            ScrutinyVerdict::Classified(Permission::Deny),
            format!("{reason}; evidence was refuted"),
        ),
        EvidenceState::Unclassified => decision(
            "scrutiny-evidence-unclassified",
            None,
            ScrutinyVerdict::Unclassified,
            "evidence state is unclassified; not an absent allowance".to_owned(),
        ),
    }
}

/// SHA-256 over the canonical rendering of the complete ladder policy.
pub fn policy_digest() -> String {
    let canonical = format!(
        "{POLICY_ID}/v{POLICY_VERSION}\nRISKS={RISKS:?}\nLADDER={LADDER:?}\nEVIDENCE=verified:base,unverified:escalate,refuted:deny,unclassified:Unclassified\n"
    );
    format!("{:x}", Sha256::digest(canonical.as_bytes()))
}

/// Render every known cell of the verified matrix with its explanation.
pub fn render_policy() -> String {
    let mut rendered = format!(
        "policy_id={POLICY_ID} policy_version={POLICY_VERSION} policy_digest={}\n",
        policy_digest()
    );
    for risk in RISKS {
        for level in LEVELS {
            rendered.push_str(
                &scrutinize(
                    ToolRisk::Classified(risk),
                    CallerLevel::Known(level),
                    EvidenceState::Verified,
                )
                .render(),
            );
            rendered.push('\n');
        }
    }
    rendered
}
