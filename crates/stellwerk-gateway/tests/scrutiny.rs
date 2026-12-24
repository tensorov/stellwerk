use stellwerk_core::contract::{PolicyLevel, RiskClass};
use stellwerk_gateway::permission::{Permission, ToolRisk};
use stellwerk_gateway::scrutiny::{
    policy_digest, render_policy, scrutinize, CallerLevel, EvidenceState, ScrutinyDecision,
    ScrutinyLevel, ScrutinyVerdict,
};
const RISKS: [RiskClass; 6] = [
    RiskClass::R0,
    RiskClass::R1,
    RiskClass::R2,
    RiskClass::R3,
    RiskClass::R4,
    RiskClass::R5,
];
const LEVELS: [PolicyLevel; 6] = [
    PolicyLevel::L0Local,
    PolicyLevel::L1SharedRead,
    PolicyLevel::L2Contributor,
    PolicyLevel::L3Maintainer,
    PolicyLevel::L4Admin,
    PolicyLevel::L5Owner,
];
const EVERY_EVIDENCE: [EvidenceState; 4] = [
    EvidenceState::Verified,
    EvidenceState::Unverified,
    EvidenceState::Refuted,
    EvidenceState::Unclassified,
];
const ALLOW: ScrutinyVerdict = ScrutinyVerdict::Classified(Permission::Allow);
const ASK: ScrutinyVerdict = ScrutinyVerdict::Classified(Permission::Ask);
const DENY: ScrutinyVerdict = ScrutinyVerdict::Classified(Permission::Deny);
const UNCLASSIFIED: ScrutinyVerdict = ScrutinyVerdict::Unclassified;
fn assert_rendered(decision: &ScrutinyDecision) {
    let rendered = decision.render();
    assert!(rendered.contains(&format!("rule_id={}", decision.rule_id)));
    assert!(rendered.contains("policy_digest="));
    assert!(rendered.contains(&decision.policy_digest));
    assert_eq!(decision.policy_digest, policy_digest());
    assert!(!decision.explanation.is_empty());
}
fn assert_unclassified(decision: &ScrutinyDecision, rule_id: &str) {
    assert_eq!(decision.verdict, UNCLASSIFIED);
    assert_eq!(decision.level, None);
    assert_eq!(decision.rule_id, rule_id);
    assert_rendered(decision);
}
#[test]
fn verified_matrix_maps_every_risk_and_level_pair_explicitly() {
    let expected = [
        [0, 0, 0, 0, 0, 0],
        [4, 4, 1, 1, 1, 1],
        [4, 4, 4, 2, 2, 2],
        [4, 4, 4, 4, 4, 3],
        [4, 4, 4, 4, 4, 3],
        [4, 4, 4, 4, 4, 4],
    ];
    let rungs = [
        ScrutinyLevel::L0,
        ScrutinyLevel::L1,
        ScrutinyLevel::L2,
        ScrutinyLevel::L3,
        ScrutinyLevel::L4,
    ];
    let verdicts = [ALLOW, ALLOW, ASK, ASK, DENY];
    for (row, risk) in RISKS.iter().enumerate() {
        for (col, level) in LEVELS.iter().enumerate() {
            let decision = scrutinize(
                ToolRisk::Classified(*risk),
                CallerLevel::Known(*level),
                EvidenceState::Verified,
            );
            let index = expected[row][col];
            assert_eq!(
                decision.level,
                Some(rungs[index]),
                "({risk:?}, {level:?}): {decision:?}"
            );
            assert_eq!(decision.verdict, verdicts[index]);
            assert_rendered(&decision);
        }
    }
}
#[test]
fn no_pair_silently_returns_allow() {
    for risk in RISKS {
        for level in LEVELS {
            let decision = scrutinize(
                ToolRisk::Classified(risk),
                CallerLevel::Known(level),
                EvidenceState::Verified,
            );
            let may_allow = risk == RiskClass::R0
                || (risk == RiskClass::R1 && level >= PolicyLevel::L2Contributor);
            if decision.verdict == ALLOW {
                assert!(may_allow, "unexpected Allow for ({risk:?}, {level:?})");
                assert!(decision.rule_id.starts_with("scrutiny-"));
                assert!(matches!(
                    decision.level,
                    Some(ScrutinyLevel::L0 | ScrutinyLevel::L1)
                ));
            } else if !may_allow {
                assert_ne!(decision.verdict, ALLOW);
            }
        }
    }
}
#[test]
fn unknown_risk_is_unclassified_for_every_level_and_evidence() {
    let callers = LEVELS
        .into_iter()
        .map(CallerLevel::Known)
        .chain(std::iter::once(CallerLevel::Unclassified));
    for caller in callers {
        for evidence in EVERY_EVIDENCE {
            let decision = scrutinize(ToolRisk::Unclassified, caller, evidence);
            assert_unclassified(&decision, "scrutiny-risk-unclassified");
        }
    }
}
#[test]
fn unknown_caller_level_is_unclassified_for_every_risk_and_evidence() {
    for risk in RISKS.map(ToolRisk::Classified) {
        for evidence in EVERY_EVIDENCE {
            let decision = scrutinize(risk, CallerLevel::Unclassified, evidence);
            assert_unclassified(&decision, "scrutiny-level-unclassified");
        }
    }
}
#[test]
fn unknown_evidence_state_is_unclassified_for_every_known_pair() {
    for risk in RISKS {
        for level in LEVELS {
            let decision = scrutinize(
                ToolRisk::Classified(risk),
                CallerLevel::Known(level),
                EvidenceState::Unclassified,
            );
            assert_unclassified(&decision, "scrutiny-evidence-unclassified");
        }
    }
}
#[test]
fn unverified_evidence_never_allows_and_escalates_to_ask() {
    for risk in RISKS {
        for level in LEVELS {
            let verified = scrutinize(
                ToolRisk::Classified(risk),
                CallerLevel::Known(level),
                EvidenceState::Verified,
            );
            let decision = scrutinize(
                ToolRisk::Classified(risk),
                CallerLevel::Known(level),
                EvidenceState::Unverified,
            );
            assert_ne!(decision.verdict, ALLOW);
            if verified.verdict == ALLOW {
                assert_eq!(decision.verdict, ASK);
                assert_eq!(decision.rule_id, "scrutiny-evidence-unverified");
                assert_eq!(
                    decision.level,
                    Some(match verified.level {
                        Some(ScrutinyLevel::L0) => ScrutinyLevel::L2,
                        Some(ScrutinyLevel::L1) => ScrutinyLevel::L3,
                        other => panic!("allow came from non-allow rung {other:?}"),
                    })
                );
            } else if verified.verdict == ASK {
                assert_eq!(decision.verdict, ASK);
                assert_eq!(decision.rule_id, "scrutiny-evidence-unverified");
                assert_eq!(decision.level, Some(ScrutinyLevel::L3));
            } else {
                assert_eq!(decision, verified);
            }
            assert_rendered(&decision);
        }
    }
}
#[test]
fn refuted_evidence_denies_every_known_pair() {
    for risk in RISKS {
        for level in LEVELS {
            let decision = scrutinize(
                ToolRisk::Classified(risk),
                CallerLevel::Known(level),
                EvidenceState::Refuted,
            );
            assert_eq!(decision.verdict, DENY);
            assert_eq!(decision.level, Some(ScrutinyLevel::L4));
            assert_eq!(decision.rule_id, "scrutiny-evidence-refuted");
            assert_rendered(&decision);
        }
    }
}
#[test]
fn l2_contributor_with_r2_reports_required_l3() {
    let decision = scrutinize(
        ToolRisk::Classified(RiskClass::R2),
        CallerLevel::Known(PolicyLevel::L2Contributor),
        EvidenceState::Verified,
    );
    assert_eq!(decision.verdict, DENY);
    assert_eq!(decision.level, Some(ScrutinyLevel::L4));
    assert_eq!(decision.rule_id, "scrutiny-below-required-level");
    assert!(decision.explanation.contains("L2Contributor"));
    assert!(decision.explanation.contains("L3Maintainer"));
    assert_rendered(&decision);
}
#[test]
fn r2_at_l3_is_ask_l2_and_r5_at_l5_is_deny_l4() {
    let ask = scrutinize(
        ToolRisk::Classified(RiskClass::R2),
        CallerLevel::Known(PolicyLevel::L3Maintainer),
        EvidenceState::Verified,
    );
    assert_eq!(ask.verdict, ASK);
    assert_eq!(ask.level, Some(ScrutinyLevel::L2));
    assert_eq!(ask.rule_id, "scrutiny-r2-ask");
    let deny = scrutinize(
        ToolRisk::Classified(RiskClass::R5),
        CallerLevel::Known(PolicyLevel::L5Owner),
        EvidenceState::Verified,
    );
    assert_eq!(deny.verdict, DENY);
    assert_eq!(deny.level, Some(ScrutinyLevel::L4));
    assert_eq!(deny.rule_id, "scrutiny-r5-deny");
}
#[test]
fn rendered_policy_is_deterministic_and_explains_every_cell() {
    let digest = policy_digest();
    assert_eq!(digest.len(), 64);
    assert!(digest.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert_eq!(digest, policy_digest());
    let rendered = render_policy();
    let lines: Vec<&str> = rendered.lines().collect();
    assert_eq!(lines.len(), 37);
    assert!(lines[0].contains("policy_digest="));
    assert!(lines[0].contains(&digest));
    for line in &lines[1..] {
        assert!(line.contains("rule_id="), "missing rule id: {line}");
        assert!(line.contains("policy_digest="), "missing digest: {line}");
        assert!(line.contains(&digest));
        assert!(line.contains("explanation="), "missing explanation: {line}");
        assert!(line.contains("verdict="), "missing verdict: {line}");
        assert!(line.contains("level="), "missing rung: {line}");
    }
}
