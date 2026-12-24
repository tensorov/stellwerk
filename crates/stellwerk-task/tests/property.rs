use std::collections::BTreeMap;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use stellwerk_core::contract::{Event, EventRisk, EventSource, RiskClass};
use stellwerk_gateway::permission::{permission_for, Permission, ToolRisk, RISK_PERMISSION};
use stellwerk_task::approval::{park, request};
use stellwerk_task::receipt::{chain, chain_tail, verify_chain, CALL_EVENT, RECEIPT_VERSION_V2};
use stellwerk_task::runner::PolicyManifest;
use stellwerk_task::taskfile::TaskFile;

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

    fn word(&mut self, max_len: usize) -> String {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789-_";
        let len = 1 + self.below(max_len as u64) as usize;
        let mut out = String::with_capacity(len);
        for _ in 0..len {
            let index = self.below(ALPHABET.len() as u64) as usize;
            out.push(ALPHABET[index] as char);
        }
        out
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

    fn mutate(&mut self, base: &str) -> String {
        let mut chars: Vec<char> = base.chars().collect();
        let edits = 1 + self.below(5) as usize;
        for _ in 0..edits {
            match self.below(3) {
                0 if !chars.is_empty() => {
                    let index = self.below(chars.len() as u64) as usize;
                    chars.remove(index);
                }
                1 => {
                    let index = self.below(chars.len() as u64 + 1) as usize;
                    chars.insert(index, self.fuzz_char());
                }
                _ if !chars.is_empty() => {
                    let index = self.below(chars.len() as u64) as usize;
                    chars[index] = self.fuzz_char();
                }
                _ => {}
            }
        }
        chars.into_iter().collect()
    }
}

fn fail(seed: u64, case: usize, detail: String) -> ! {
    panic!("property failed: seed={seed:#018x} case={case}: {detail}");
}

fn call_event(rng: &mut Rng, case: usize, index: usize) -> Event {
    let mut payload = BTreeMap::new();
    for (key, value) in [
        ("task_id", format!("task-{}", rng.word(12))),
        ("tool", rng.word(12)),
        ("module", rng.word(12)),
        ("status", rng.word(12)),
        (
            "interactive",
            if rng.below(2) == 0 { "true" } else { "false" }.to_owned(),
        ),
        (
            "output_sha256",
            format!("{:x}", Sha256::digest(rng.next().to_be_bytes())),
        ),
        ("receipt_version", RECEIPT_VERSION_V2.to_owned()),
        ("policy_id", rng.word(12)),
        ("policy_version", rng.below(1000).to_string()),
        ("policy_digest", format!("{:064x}", rng.next())),
        ("rule_id", rng.word(12)),
        ("reason_code", rng.word(12)),
    ] {
        payload.insert(key.to_owned(), value);
    }
    Event {
        id: format!("event-{case}-{index}"),
        source: EventSource::System,
        event_type: CALL_EVENT.to_owned(),
        actor: rng.word(12),
        workspace: Some(rng.word(16)),
        risk: EventRisk::Classified(match rng.below(6) {
            0 => RiskClass::R0,
            1 => RiskClass::R1,
            2 => RiskClass::R2,
            3 => RiskClass::R3,
            4 => RiskClass::R4,
            _ => RiskClass::R5,
        }),
        payload,
        ts: "2026-12-18T00:00:00Z".to_owned(),
    }
}

fn check_receipt_chain(events: &[Event]) -> Result<(), String> {
    let first = chain(events).map_err(|err| format!("first chain failed: {err}"))?;
    let second = chain(events).map_err(|err| format!("second chain failed: {err}"))?;
    if first != second {
        return Err("chain is not idempotent for the same events".to_owned());
    }
    let tail = chain_tail(&first);
    let expected_tail = first.last().map(|receipt| receipt.hash.clone());
    if expected_tail.is_none() {
        return Err("generated chain unexpectedly had no receipts".to_owned());
    }
    if verify_chain(&first, first.len() as u64, &tail).is_err() {
        return Err(format!("verify_chain rejected its own tail `{tail}`"));
    }
    for (index, receipt) in first.iter().enumerate() {
        if receipt.hash != second[index].hash {
            return Err(format!("receipt {index} hash differs between runs"));
        }
        if index > 0 && receipt.prev != first[index - 1].hash {
            return Err(format!("receipt {index} prev does not match predecessor"));
        }
    }
    Ok(())
}

#[test]
fn generated_receipt_chains_are_idempotent() {
    let seed = SEED;
    let mut rng = Rng::new(seed);
    for case in 0..CASES {
        let count = 1 + rng.below(8) as usize;
        let events: Vec<Event> = (0..count).map(|i| call_event(&mut rng, case, i)).collect();
        if let Err(detail) = check_receipt_chain(&events) {
            fail(seed, case, detail);
        }
    }
}

#[test]
fn receipt_property_failure_reports_seed() {
    let seed = 0x0123_4567_89ab_cdef;
    let result = std::panic::catch_unwind(|| {
        let mut event = call_event(&mut Rng::new(seed), 0, 0);
        event.event_type = "run.other".to_owned();
        if let Err(detail) = check_receipt_chain(&[event]) {
            fail(seed, 0, detail);
        }
    });
    let payload = match result {
        Ok(()) => panic!("an event with no receipts must fail the chain property"),
        Err(payload) => payload,
    };
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or("<non-string panic>");
    assert!(
        message.contains(&format!("seed={seed:#018x}")),
        "failure did not print seed: {message}"
    );
}

#[test]
fn generated_policy_digests_are_stable() {
    let seed = SEED;
    let mut rng = Rng::new(seed);
    for case in 0..CASES {
        let raw = format!(
            "[policy]\nid = \"{}\"\nversion = {}\n\n[[rule]]\nrule_id = \"{}\"\nreason_code = \"{}\"\npriority = 1\nrisk = \"R{}\"\nmin_caller = \"L3Maintainer\"\nverdict = \"allow\"\n",
            rng.word(12),
            rng.below(1000),
            rng.word(12),
            rng.word(12),
            rng.below(6),
        );
        let first = match PolicyManifest::parse(&raw) {
            Ok(manifest) => manifest,
            Err(err) => fail(seed, case, format!("first parse failed: {err}")),
        };
        let second = match PolicyManifest::parse(&raw) {
            Ok(manifest) => manifest,
            Err(err) => fail(seed, case, format!("second parse failed: {err}")),
        };
        let expected = format!("{:x}", Sha256::digest(raw.as_bytes()));
        if first != second {
            fail(
                seed,
                case,
                "same policy text produced different manifests".to_owned(),
            );
        }
        if first.digest != expected || second.digest != expected {
            fail(
                seed,
                case,
                format!("policy digest {} != sha256 {}", first.digest, expected),
            );
        }
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellwerk-property-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    if let Err(err) = std::fs::create_dir_all(&dir) {
        panic!("cannot create scratch dir {}: {err}", dir.display());
    }
    dir
}

const VALID_TASK_TOML: &str = r#"[task]
id = "task-001"
goal = "fuzz baseline"
workspace_ref = "ws-main"
model_ref = "binding-01"
packet = "packet-01"
profile = "pi"

[task.limits]
max_files = 10
max_diff_lines = 200
timeout_seconds = 300
max_retries = 3
context_budget_tokens = 8192
data_class = "internal"
"#;

const VALID_POLICY_TOML: &str = r#"[policy]
id = "policy-001"
version = 1

[[rule]]
rule_id = "rule-001"
reason_code = "ok"
priority = 1
risk = "R0"
min_caller = "L0Local"
verdict = "allow"
"#;

fn assert_toml_parsers_do_not_panic(seed: u64, case: usize, raw: &str) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = TaskFile::from_toml_str(raw);
        let _ = PolicyManifest::parse(raw);
    }));
    if result.is_err() {
        fail(seed, case, format!("TOML parser panicked on {raw:?}"));
    }
}

#[test]
fn generated_toml_inputs_never_panic() {
    let seed = SEED;
    let mut rng = Rng::new(seed);
    for case in 0..CASES {
        let raw = rng.fuzz_text(128);
        assert_toml_parsers_do_not_panic(seed, case, &raw);
        let mutated_task = rng.mutate(VALID_TASK_TOML);
        assert_toml_parsers_do_not_panic(seed, case, &mutated_task);
        let mutated_policy = rng.mutate(VALID_POLICY_TOML);
        assert_toml_parsers_do_not_panic(seed, case, &mutated_policy);
    }
}

fn all_risk_classes() -> [RiskClass; 6] {
    [
        RiskClass::R0,
        RiskClass::R1,
        RiskClass::R2,
        RiskClass::R3,
        RiskClass::R4,
        RiskClass::R5,
    ]
}

fn risk_ordinal(class: RiskClass) -> usize {
    match class {
        RiskClass::R0 => 0,
        RiskClass::R1 => 1,
        RiskClass::R2 => 2,
        RiskClass::R3 => 3,
        RiskClass::R4 => 4,
        RiskClass::R5 => 5,
    }
}

fn permission_severity(permission: Permission) -> u8 {
    match permission {
        Permission::Allow => 0,
        Permission::Ask => 1,
        Permission::Deny => 2,
    }
}

#[test]
fn risk_permission_table_is_total_and_matches_permission_for() {
    let seed = SEED;
    let classes = all_risk_classes();
    if RISK_PERMISSION.len() != classes.len() {
        fail(
            seed,
            0,
            format!(
                "RISK_PERMISSION has {} rows, expected {}",
                RISK_PERMISSION.len(),
                classes.len()
            ),
        );
    }
    let mut seen = [false; 6];
    for (class, table_permission) in RISK_PERMISSION {
        let index = risk_ordinal(class);
        if seen[index] {
            fail(
                seed,
                index,
                format!("duplicate RiskClass in table: {class:?}"),
            );
        }
        seen[index] = true;
        match permission_for(ToolRisk::Classified(class)) {
            Ok(actual) if actual == table_permission => {}
            Ok(actual) => fail(
                seed,
                index,
                format!("{class:?}: table says {table_permission:?}, function says {actual:?}"),
            ),
            Err(err) => fail(
                seed,
                index,
                format!("{class:?}: permission_for failed: {err}"),
            ),
        }
    }
    if let Some(missing) = seen.iter().position(|covered| !covered) {
        fail(
            seed,
            missing,
            "RISK_PERMISSION omits a RiskClass".to_owned(),
        );
    }
    for class in classes {
        if let Err(err) = permission_for(ToolRisk::Classified(class)) {
            fail(
                seed,
                risk_ordinal(class),
                format!("{class:?}: permission_for failed: {err}"),
            );
        }
    }
}

#[test]
fn risk_permission_severity_never_decreases() {
    let seed = SEED;
    let classes = all_risk_classes();
    let mut last = 0u8;
    for class in classes {
        let actual = match permission_for(ToolRisk::Classified(class)) {
            Ok(actual) => actual,
            Err(err) => fail(
                seed,
                risk_ordinal(class),
                format!("{class:?}: permission_for failed: {err}"),
            ),
        };
        let severity = permission_severity(actual);
        if severity < last {
            fail(
                seed,
                risk_ordinal(class),
                format!("{class:?} dropped severity from {last} to {severity}"),
            );
        }
        last = severity;
    }
    match permission_for(ToolRisk::Unclassified) {
        Ok(Permission::Deny) => {}
        Ok(actual) => fail(
            seed,
            0,
            format!("Unclassified must be an explicit Deny, got {actual:?}"),
        ),
        Err(err) => fail(seed, 0, format!("Unclassified failed: {err}")),
    }
}

#[test]
fn generated_approval_request_hashes_are_idempotent() {
    let seed = SEED;
    let mut rng = Rng::new(seed);
    let inbox = scratch("approval");
    for case in 0..CASES {
        let req = request(
            &format!("run-{}", rng.word(12)),
            &format!("task-{}", rng.word(12)),
            &rng.word(12),
            match rng.below(6) {
                0 => ToolRisk::Classified(RiskClass::R0),
                1 => ToolRisk::Classified(RiskClass::R1),
                2 => ToolRisk::Classified(RiskClass::R2),
                3 => ToolRisk::Classified(RiskClass::R3),
                4 => ToolRisk::Classified(RiskClass::R4),
                _ => ToolRisk::Classified(RiskClass::R5),
            },
        );
        let first = match park(&req, &inbox) {
            Ok(hash) => hash,
            Err(err) => fail(seed, case, format!("first park failed: {err}")),
        };
        let second = match park(&req, &inbox) {
            Ok(hash) => hash,
            Err(err) => fail(seed, case, format!("second park failed: {err}")),
        };
        let bytes = match std::fs::read(inbox.join(format!("{}.json", req.run_id))) {
            Ok(bytes) => bytes,
            Err(err) => fail(seed, case, format!("read parked request: {err}")),
        };
        let on_disk = format!("{:x}", Sha256::digest(&bytes));
        if first != second || first != on_disk {
            fail(
                seed,
                case,
                format!("hashes differ: first={first} second={second} disk={on_disk}"),
            );
        }
    }
    let _ = std::fs::remove_dir_all(&inbox);
}
