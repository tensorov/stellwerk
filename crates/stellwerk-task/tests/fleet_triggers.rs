//! E-02: deterministic trigger matching, ambiguity, priority, and stable ids.

use std::collections::BTreeSet;

use stellwerk_core::contract::RiskClass;
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_task::fleet::{evaluate_triggers, FleetTrigger, TriggerInput, TriggerOutcome};

fn tags(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

fn trigger(
    id: &str,
    priority: u32,
    path: &str,
    risk: RiskClass,
    required_tags: &[&str],
) -> FleetTrigger {
    FleetTrigger {
        id: id.to_owned(),
        priority,
        path: Some(path.to_owned()),
        risk: Some(risk),
        tags: tags(required_tags),
        task_template: "ci/build".to_owned(),
    }
}

fn input(path: &str, risk: ToolRisk, values: &[&str]) -> TriggerInput {
    TriggerInput {
        path: path.to_owned(),
        risk,
        tags: tags(values),
    }
}

#[test]
fn exact_match_generates_same_task_id_twice() {
    let rule = trigger("build", 5, "src", RiskClass::R2, &["ci", "rust"]);
    let request = input(
        "src/lib.rs",
        ToolRisk::Classified(RiskClass::R2),
        &["rust", "ci", "extra"],
    );
    let first = evaluate_triggers(std::slice::from_ref(&rule), &request);
    let second = evaluate_triggers(std::slice::from_ref(&rule), &request);
    assert_eq!(first, second, "same inputs must produce same task id");
    let TriggerOutcome::Matched {
        task_id,
        trigger_id,
        priority,
    } = first
    else {
        panic!("expected match, got {first:?}");
    };
    assert_eq!(trigger_id, "build");
    assert_eq!(priority, 5);
    assert!(task_id.starts_with("fleet-task-"));
    assert_eq!(task_id.len(), "fleet-task-".len() + 32);
}

#[test]
fn mismatched_path_risk_or_tag_is_explicit_no_match() {
    let rule = trigger("build", 5, "src", RiskClass::R2, &["ci", "rust"]);
    let cases = [
        input(
            "docs/readme.md",
            ToolRisk::Classified(RiskClass::R2),
            &["ci", "rust"],
        ),
        input(
            "src/lib.rs",
            ToolRisk::Classified(RiskClass::R3),
            &["ci", "rust"],
        ),
        input("src/lib.rs", ToolRisk::Classified(RiskClass::R2), &["ci"]),
    ];
    for request in cases {
        assert_eq!(
            evaluate_triggers(std::slice::from_ref(&rule), &request),
            TriggerOutcome::NoMatch
        );
    }
    assert_eq!(
        evaluate_triggers(
            &[],
            &input("src/lib.rs", ToolRisk::Classified(RiskClass::R2), &["ci"])
        ),
        TriggerOutcome::NoMatch
    );
}

#[test]
fn equal_priority_matches_are_ambiguous_and_do_not_depend_on_insertion_order() {
    let left = trigger("alpha", 7, "src", RiskClass::R2, &["ci"]);
    let right = trigger("zeta", 7, "src", RiskClass::R2, &["ci"]);
    let request = input("src/lib.rs", ToolRisk::Classified(RiskClass::R2), &["ci"]);
    let forward = evaluate_triggers(&[left.clone(), right.clone()], &request);
    let reverse = evaluate_triggers(&[right, left], &request);
    assert_eq!(forward, reverse);
    assert_eq!(
        forward,
        TriggerOutcome::Ambiguous {
            priority: 7,
            trigger_ids: vec!["alpha".to_owned(), "zeta".to_owned()],
        }
    );
}

#[test]
fn declared_priority_resolves_multiple_matches() {
    let low = trigger("low", 2, "src", RiskClass::R2, &["ci"]);
    let high = trigger("high", 9, "src", RiskClass::R2, &["ci"]);
    let request = input("src/lib.rs", ToolRisk::Classified(RiskClass::R2), &["ci"]);
    let forward = evaluate_triggers(&[low.clone(), high.clone()], &request);
    let reverse = evaluate_triggers(&[high, low], &request);
    assert_eq!(forward, reverse);
    assert!(matches!(
        forward,
        TriggerOutcome::Matched { ref trigger_id, priority: 9, .. } if trigger_id == "high"
    ));
}

#[test]
fn unclassified_risk_never_triggers() {
    let rule = FleetTrigger {
        id: "wildcard".to_owned(),
        priority: 100,
        path: None,
        risk: None,
        tags: BTreeSet::new(),
        task_template: "ci/any".to_owned(),
    };
    let request = input("src/lib.rs", ToolRisk::Unclassified, &[]);
    assert_eq!(
        evaluate_triggers(&[rule], &request),
        TriggerOutcome::UnclassifiedRisk
    );
}
