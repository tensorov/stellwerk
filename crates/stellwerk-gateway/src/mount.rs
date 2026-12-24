//! Lazy module installation: context budget decides whether to connect.
//!
//! Selective selection, by increasing age `cost_tokens`: cheap basic tools needed
//! more, but the order does not depend on the order of input — and that is why two sessions with one
//! a set of modules would receive different budgets. Installation decides what fits into, not what is allowed: risk is excluded only from R5, and
//! a context, not what is allowed: risk is excluded only from R5, and `Ask` at R3/R4
//! is being analyzed at the time of invocation, in `decide` (In1, In4).
//!
//! GREEN M3/packet-08: greedy pass through by ascending price, risk exclusion.

use std::collections::HashSet;

use thiserror::Error;

use stellwerk_core::contract::{ModuleKind, RiskClass};

/// Risk module: `Classified(RiskClass)` or `Unclassified` (In2), and NOT
/// `Option<RiskClass>` — `None` translates silently into `R0`therefore, the absence of
/// data becomes a resolution. Re-export from `permission`and not the second
/// declaration: risk during installation and risk in `decide` must be of the same type.
pub use crate::permission::ToolRisk;

/// Candidate module: everything known about it before the decision on installation.
#[derive(Debug, Clone)]
pub struct Candidate {
    /// Module name: caught by it again.
    pub name: String,
    /// Module type from `modules.toml`.
    pub kind: ModuleKind,
    /// Token price: number of `measure` (`context_cost_tokens`).
    pub cost_tokens: u64,
    /// Risk. `Unclassified` — state, not zero risk.
    pub risk: ToolRisk,
    /// Session risk budget shift: AttestationGate −1 (REMOVES risk), network MCP +1.
    pub risk_delta: i64,
}

/// What is mounted and what is rejected — with reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountPlan {
    /// Names of mounted, sorted by age `cost_tokens`.
    pub mounted: Vec<String>,
    /// Filtered: name and reason. Reason is mandatory: «not classified» and
    /// «expensive» in the investigation — different things. Order — order of greedy run
    /// (in ascending order `cost_tokens`), not order of entry.
    pub skipped: Vec<(String, SkipReason)>,
}

/// Why the module is not mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// It does not fit the remaining budget. Greedy run continues.
    OverBudget,
    /// R5 — irreversible destruction. The only risk section.
    TooRisky,
    /// Name already mounted: repeat.
    Duplicate,
    /// `ModuleKind::Skill`: does not give tools, context price.
    Disabled,
    /// Risk not defined. Not `R0`: unknown does not mean cheap.
    Unclassified,
}

/// Planning failure. There are no variants: planning does not go to the external world.
#[derive(Debug, Error)]
pub enum MountError {}

/// Install what fits within the budget: a greedy path by increasing price.
///
/// The order of entry does not affect the result — otherwise, two sessions with the same modules would have different budgets, and the difference would be imperceptible from a switch.
/// The modules received different budgets, and the difference was imperceptible from a switch.
/// the composition. The second field of sorting makes the run deterministic when
/// at equal prices.
///
/// Refusal of the entire set due to a single expensive module is worse than cheap ones
/// tools: failure is `OverBudget` and continuation of the run.
///
/// Order of checks — type, risk, name, budget: the first three depend on the accumulated
/// not on the budget, and the budget is the only accumulative condition.
pub fn plan(candidates: &[Candidate], budget_tokens: u64) -> Result<MountPlan, MountError> {
    let mut ordered: Vec<&Candidate> = candidates.iter().collect();
    ordered.sort_by_key(|c| (c.cost_tokens, c.name.as_str()));

    let mut result = MountPlan {
        mounted: Vec::new(),
        skipped: Vec::new(),
    };
    // Names of mounted: the repetition is determined by the composition, not the budget, and
    // the repetition is considered only the name that has already been mounted.
    let mut mounted_names: HashSet<&str> = HashSet::with_capacity(ordered.len());
    // Tokens were spent. Overfilling instead of overage: budget comes in
    // from outside, and `u64::MAX + 1` — not a reason to panic.
    let mut spent: u64 = 0;

    for candidate in ordered {
        // Name is copied once: any branch puts it either in `mounted`, or in
        // `skipped`, and the result should survive `candidates`.
        let name = candidate.name.clone();
        match candidate.kind {
            // Skill — instruction: instruments do not give, context price pays.
            ModuleKind::Skill => {
                result.skipped.push((name, SkipReason::Disabled));
                continue;
            }
            ModuleKind::Mcp => {}
        }

        // V2: Unknown risk — state, not R0, and it is cut off before
        // arithmetic: 'unknown plus minus one' has no meaning. It would resolve the absence of data.
        // `unwrap_or(R0)` would convert the absence of data into a resolution.
        let class = match candidate.risk {
            ToolRisk::Classified(class) => class,
            ToolRisk::Unclassified => {
                result.skipped.push((name, SkipReason::Unclassified));
                continue;
            }
        };

        // Risk section — only R5. The previous 'higher R2 → TooRisky' made decisions
        // V1/V4 dead code: R3/R4 are mounted, they are `Ask` , `decide`.
        if hits_risk_ceiling(class, candidate.risk_delta) {
            result.skipped.push((name, SkipReason::TooRisky));
            continue;
        }

        if mounted_names.contains(candidate.name.as_str()) {
            result.skipped.push((name, SkipReason::Duplicate));
            continue;
        }

        // The budget invariant holds on filling and integer summation: `u64`
        // Prices are not mixed with a sign-changing risk shift.
        let next = spent.saturating_add(candidate.cost_tokens);
        if next > budget_tokens {
            result.skipped.push((name, SkipReason::OverBudget));
            continue;
        }

        spent = next;
        mounted_names.insert(candidate.name.as_str());
        result.mounted.push(name);
    }

    Ok(result)
}

/// The 5th order number R5 — the only class that isolates the installation.
const RISK_CEILING_RANK: i64 = 5;

/// Does the shift of the budget session ceiling the risk ceiling?
///
/// Is considered a comparison, not a materialization of the class: the only question of installation
/// — 'is it R5 or not', and the class after the shift is no longer needed. The 5th order is the only one that is not needed after the shift.
/// the numbers are issued, not printed out, by `Ord`the appearance of R6 will require
/// the compiler to require a solution here, as in `permission_for_class`.
///
/// Saturation, not overflow: `risk_delta = i64::MAX` — this is 'very high', and
/// not panic in debugging. The lower boundary is not needed — it's just about the upper one.
fn hits_risk_ceiling(class: RiskClass, delta: i64) -> bool {
    let rank = match class {
        RiskClass::R0 => 0,
        RiskClass::R1 => 1,
        RiskClass::R2 => 2,
        RiskClass::R3 => 3,
        RiskClass::R4 => 4,
        RiskClass::R5 => RISK_CEILING_RANK,
    };
    rank.saturating_add(delta) >= RISK_CEILING_RANK
}
