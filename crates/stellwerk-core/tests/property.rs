use serde_json::json;
use stellwerk_core::contract::{
    Action, Event, EventRisk, EvidenceEntry, ModelBinding, PolicyLevel, RiskClass, TaskSpec,
    WorkspaceMembership,
};

const SEED: u64 = 0x5eed_c0de_1234_5678;
const CASES: usize = 100;

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: u64) -> u64 {
        self.next() % limit
    }

    fn fuzz_char(&mut self) -> char {
        const ALPHABET: &[char] = &[
            'a', 'b', 'c', '0', '1', '9', ' ', '\n', '\t', '\r', '{', '}', '[', ']', '"', '\\',
            ':', ',', '.', '-', '+', '_', '#', '\'', 'é', 'ω', '💥',
        ];
        ALPHABET[self.below(ALPHABET.len() as u64) as usize]
    }

    fn fuzz_text(&mut self, max_len: usize) -> String {
        let len = self.below(max_len as u64 + 1) as usize;
        (0..len).map(|_| self.fuzz_char()).collect()
    }
}

fn fail(seed: u64, case: usize, detail: String) -> ! {
    panic!("property failed: seed={seed:#018x} case={case}: {detail}");
}

fn risk(ordinal: u64) -> RiskClass {
    match ordinal {
        0 => RiskClass::R0,
        1 => RiskClass::R1,
        2 => RiskClass::R2,
        3 => RiskClass::R3,
        4 => RiskClass::R4,
        _ => RiskClass::R5,
    }
}

fn level_ordinal(level: PolicyLevel) -> u8 {
    match level {
        PolicyLevel::L0Local => 0,
        PolicyLevel::L1SharedRead => 1,
        PolicyLevel::L2Contributor => 2,
        PolicyLevel::L3Maintainer => 3,
        PolicyLevel::L4Admin => 4,
        PolicyLevel::L5Owner => 5,
    }
}

fn level(ordinal: u64) -> PolicyLevel {
    match ordinal {
        0 => PolicyLevel::L0Local,
        1 => PolicyLevel::L1SharedRead,
        2 => PolicyLevel::L2Contributor,
        3 => PolicyLevel::L3Maintainer,
        4 => PolicyLevel::L4Admin,
        _ => PolicyLevel::L5Owner,
    }
}

fn action(ordinal: u64) -> Action {
    match ordinal {
        0 => Action::ReadWorkspace,
        1 => Action::WriteWorkspace,
        2 => Action::RunTask,
        3 => Action::UpdateModule,
        4 => Action::ManageMembers,
        _ => Action::GrantRoles,
    }
}

#[test]
fn generated_risk_ladder_is_monotonic_and_round_trips() {
    let seed = SEED;
    let mut rng = Rng::new(seed);
    for case in 0..CASES {
        let raw_a = rng.below(6);
        let raw_b = rng.below(6);
        let (low, high) = if raw_a <= raw_b {
            (raw_a, raw_b)
        } else {
            (raw_b, raw_a)
        };
        let low_class = risk(low);
        let low_level = low_class.required_level();
        let high_class = risk(high);
        let high_level = high_class.required_level();
        let low_ordinal = level_ordinal(low_level);
        let high_ordinal = level_ordinal(high_level);
        if high_ordinal < low_ordinal {
            fail(
                seed,
                case,
                format!(
                    "{high_class:?} requires {high_level:?}, below {low_class:?} -> {low_level:?}"
                ),
            );
        }

        for class in [low_class, high_class] {
            for risk in [
                EventRisk::Classified(class),
                EventRisk::Unclassified,
                EventRisk::NotApplicable,
            ] {
                let wire = match serde_json::to_value(risk) {
                    Ok(wire) => wire,
                    Err(err) => fail(seed, case, format!("serialize {risk:?}: {err}")),
                };
                let back = match serde_json::from_value::<EventRisk>(wire.clone()) {
                    Ok(back) => back,
                    Err(err) => fail(seed, case, format!("deserialize {wire}: {err}")),
                };
                if back != risk {
                    fail(seed, case, format!("round trip {risk:?} became {back:?}"));
                }
            }
        }
    }
}

#[test]
fn unknown_risk_tokens_never_become_allow() {
    let seed = SEED;
    let mut rng = Rng::new(seed);
    for case in 0..CASES {
        let token = format!("R{}", 6 + rng.below(100));
        if serde_json::from_value::<EventRisk>(json!(token)).is_ok() {
            fail(seed, case, format!("unknown token `{token}` was accepted"));
        }
    }
}

#[test]
fn generated_policy_permits_is_upward_closed() {
    let seed = SEED;
    let mut rng = Rng::new(seed);
    for case in 0..CASES {
        let action = action(rng.below(6));
        let raw_a = rng.below(6);
        let raw_b = rng.below(6);
        let (low, high) = if raw_a <= raw_b {
            (raw_a, raw_b)
        } else {
            (raw_b, raw_a)
        };
        let low_level = level(low);
        let high_level = level(high);
        if low_level.permits(action) && !high_level.permits(action) {
            fail(
                seed,
                case,
                format!("{low_level:?} permits {action:?}, but {high_level:?} does not"),
            );
        }
        if !PolicyLevel::L5Owner.permits(action) {
            fail(seed, case, format!("L5Owner does not permit {action:?}"));
        }
        if PolicyLevel::L0Local.permits(Action::GrantRoles) {
            fail(seed, case, "L0Local permits GrantRoles".to_owned());
        }
    }
}

#[test]
fn generated_contract_json_never_panics() {
    let seed = SEED;
    let mut rng = Rng::new(seed);
    for case in 0..CASES {
        let raw = rng.fuzz_text(96);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = serde_json::from_str::<Event>(&raw);
            let _ = serde_json::from_str::<TaskSpec>(&raw);
            let _ = serde_json::from_str::<ModelBinding>(&raw);
            let _ = serde_json::from_str::<EvidenceEntry>(&raw);
            let _ = serde_json::from_str::<WorkspaceMembership>(&raw);
            let _ = serde_json::from_str::<EventRisk>(&raw);
        }));
        if result.is_err() {
            fail(
                seed,
                case,
                format!("contract JSON parser panicked on {raw:?}"),
            );
        }
    }
}
