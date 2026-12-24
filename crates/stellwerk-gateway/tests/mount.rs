//! Tests for `plan` — lazy mounting: budget selects what to mount (M3-07).
//! RED: `plan` — placeholder, eight scenarios fail, build runs.

use stellwerk_core::contract::{ModuleKind, RiskClass};
use stellwerk_gateway::mount::{plan, Candidate, MountPlan, SkipReason, ToolRisk};

/// The risk-free module `modules.toml` is `UNKNOWN`a set of tests that should not
/// be read as "no risk".
const R0: ToolRisk = ToolRisk::Classified(RiskClass::R0);
const R1: ToolRisk = ToolRisk::Classified(RiskClass::R1);
const UNKNOWN: ToolRisk = ToolRisk::Unclassified;

/// Candidates from the lines `(name, price, risk, risk shift)`: rustfmt runs
/// Literal exceeds 18 characters in seven lines, and eight scenarios would not fit in the packet limit.
/// — a column, not hidden. `risk_delta` — a column, not hidden. `..base()`.
fn cands(rows: &[(&str, u64, ToolRisk, i64)]) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::with_capacity(rows.len());
    for &(name, cost_tokens, risk, risk_delta) in rows {
        let candidate = Candidate {
            name: name.into(),
            kind: ModuleKind::Mcp,
            cost_tokens,
            risk,
            risk_delta,
        };
        out.push(candidate);
    }
    out
}

/// Budget plan: does not fall on any scenario, and eight identical.
/// one `.expect` form. `Result` as such.
fn planned(rows: &[(&str, u64, ToolRisk, i64)], budget: u64) -> MountPlan {
    plan(&cands(rows), budget).expect("Planning does not fall")
}

#[test]
fn cheap_modules_mount_first_in_ascending_cost() {
    // Given: submitted by the first, budget for everything. Then: by increasing price.
    let rows = &[("reg", 90, R1, 0), ("web", 30, R0, 0), ("api", 60, R1, 0)];
    assert_eq!(planned(rows, 300).mounted, vec!["web", "api", "reg"]);
}

#[test]
fn same_module_set_gets_the_same_budget_in_any_order() {
    // Given: one set with two orders, budget cuts in the middle. Then: plans
    // match — otherwise the difference would be indistinguishable from a change in composition.
    let a = &[("web", 30, R0, 0), ("api", 60, R1, 0), ("reg", 90, R1, 0)];
    let b = &[("reg", 90, R1, 0), ("web", 30, R0, 0), ("api", 60, R1, 0)];
    assert_eq!(planned(a, 90), planned(b, 90), "One set — one budget");
}

#[test]
fn over_budget_module_is_skipped_and_mounting_continues() {
    // Given: names in reverse order (a_big is the most expensive, c_cheap is the cheapest
    // b_base) — implementation, sorts by name, fails. Then: greedy pass, not a refusal
    // to set due to one expensive: 100 + 200 within budget.
    let rows = &[
        ("a_big", 5_000, R1, 0),
        ("b_base", 100, R0, 0),
        ("c_cheap", 200, R1, 0),
    ];
    let r = planned(rows, 400);
    assert_eq!(r.mounted, vec!["b_base", "c_cheap"]);
    assert_eq!(r.skipped, [("a_big".to_string(), SkipReason::OverBudget)]);
}

#[test]
fn unclassified_risk_is_skipped_and_never_mounts() {
    // Given: The cheapest and fully within budget — only risk can be eliminated. Then:
    // V2 — "unknown risk" is a state, not a zero risk: the reason is visible.
    let r = planned(&[("unknown", 10, UNKNOWN, 0)], 400);
    assert!(r.mounted.is_empty(), "It is not installed: {r:?}");
    let skipped = [("unknown".to_string(), SkipReason::Unclassified)];
    assert_eq!(r.skipped, skipped);
}

#[test]
fn unclassified_is_not_the_same_verdict_as_over_budget() {
    // Given: two skips for different reasons in one run. Then: "not classified" and "expensive" in the investigation do not mix.
    // Given: R4 raised to R5; R3 raised to R4; AttestationGate, which risk
    let r = planned(&[("unknown", 10, UNKNOWN, 0), ("huge", 500, R0, 0)], 400);
    let expected = [
        ("unknown".to_string(), SkipReason::Unclassified),
        ("huge".to_string(), SkipReason::OverBudget),
    ];
    assert_eq!(r.skipped, expected);
}

#[test]
fn r5_is_the_only_risk_cut_and_ask_survives_mounting() {
    // Given: R4 raised to R5; R3 raised to R4; AttestationGate, which risk
    // Takes; R5 as is. All within budget — only risk. Then: R3/R4
    // They are mounted, their `Ask` They are disassembled in `decide` (V1, V4).
    let rows = &[
        ("network", 100, ToolRisk::Classified(RiskClass::R4), 1),
        ("secrets", 200, ToolRisk::Classified(RiskClass::R3), 1),
        ("forge", 300, R1, -1),
        ("nuke", 400, ToolRisk::Classified(RiskClass::R5), 0),
    ];
    let r = planned(rows, 800);
    assert_eq!(r.mounted, vec!["secrets", "forge"]);
    let expected = [
        ("network".to_string(), SkipReason::TooRisky),
        ("nuke".to_string(), SkipReason::TooRisky),
    ];
    assert_eq!(r.skipped, expected);
}

#[test]
fn repeated_name_is_a_duplicate() {
    // Given: two MCPs with the same name, both in budget — otherwise, the explanation would have skipped.
    // There is still a budget shortage, and the test would not be the right one.
    let r = planned(&[("note", 100, R1, 0), ("note", 700, R1, 0)], 1_000);
    assert_eq!(r.mounted, vec!["note"]);
    assert_eq!(r.skipped, [("note".to_string(), SkipReason::Duplicate)]);
}

#[test]
fn skill_module_is_never_mounted_even_at_zero_price() {
    // Given: Skill with 0 tokens and known risk R0 — there is no reason other than
    // Disabled, it does not explain itself. Then: the instruction pays for context, and
    // There is nothing to mount.
    let mut c = cands(&[("handbook", 0, R0, 0)]);
    c[0].kind = ModuleKind::Skill;
    let r = plan(&c, 400).expect("Planning does not fall");
    assert!(r.mounted.is_empty(), "Skill is not installed: {r:?}");
    assert_eq!(r.skipped, [("handbook".to_string(), SkipReason::Disabled)]);
}
