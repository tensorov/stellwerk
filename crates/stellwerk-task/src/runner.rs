//! # Worker launch and parsing of Pi stream
//!
//! Runner - boundary where foreign process becomes federation events: Pi starts
//! INSIDE sandbox (`command` sends an unread command to refuse the program
//! does not merge with the sandbox rejection), but its stdout is read line by line.
//!
//! Stream — UNtrusted input, and the line may be non-JSON. Silently pass it
//! cannot: run, lost step, indistinguishable from a run without a step (Law 6).
//!
//! RED M2/packet-09: bodies — `unimplemented!()` (implementation — M2/packet-10).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{SystemTime, UNIX_EPOCH};

pub use policy::{
    PolicyError, PolicyLookup, PolicyManifest, PolicyOutcome, PolicyRef, PolicyRule,
    POLICY_CHECKPOINT_EVENT,
};

mod policy {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::OnceLock;

    use serde::Deserialize;
    use sha2::{Digest, Sha256};
    use stellwerk_core::contract::{PolicyLevel, RiskClass};
    use stellwerk_gateway::permission::ToolRisk;
    use thiserror::Error;

    pub const POLICY_CHECKPOINT_EVENT: &str = "policy.checkpoint";

    const EMBEDDED_POLICY: &str = include_str!("../../../policy.toml");

    #[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawManifest {
        policy: RawHeader,
        #[serde(default)]
        rule: Vec<RawRule>,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawHeader {
        id: String,
        version: u64,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RawRule {
        rule_id: String,
        reason_code: String,
        priority: u32,
        risk: String,
        min_caller: PolicyLevel,
        verdict: PolicyOutcome,
    }

    /// What a policy row says the gate should do. This is deliberately separate
    /// from [`super::CallVerdict`]: a policy row names a *rule*, while a verdict
    /// names what happened after the caller, data class, and interactivity were
    /// applied.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
    #[serde(rename_all = "lowercase")]
    pub enum PolicyOutcome {
        Allow,
        Ask,
        Deny,
    }

    impl PolicyOutcome {
        pub fn label(self) -> &'static str {
            match self {
                Self::Allow => "allow",
                Self::Ask => "ask",
                Self::Deny => "deny",
            }
        }

        fn rank(self) -> u8 {
            match self {
                Self::Allow => 0,
                Self::Ask => 1,
                Self::Deny => 2,
            }
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum RuleRisk {
        Classified(RiskClass),
        Unclassified,
    }

    impl RuleRisk {
        fn parse(raw: &str) -> Result<Self, PolicyError> {
            match raw {
                "R0" => Ok(Self::Classified(RiskClass::R0)),
                "R1" => Ok(Self::Classified(RiskClass::R1)),
                "R2" => Ok(Self::Classified(RiskClass::R2)),
                "R3" => Ok(Self::Classified(RiskClass::R3)),
                "R4" => Ok(Self::Classified(RiskClass::R4)),
                "R5" => Ok(Self::Classified(RiskClass::R5)),
                "unclassified" => Ok(Self::Unclassified),
                other => Err(PolicyError::Invalid("risk", other.to_owned())),
            }
        }

        fn matches(self, risk: ToolRisk) -> bool {
            match (self, risk) {
                (Self::Classified(left), ToolRisk::Classified(right)) => left == right,
                (Self::Unclassified, ToolRisk::Unclassified) => true,
                _ => false,
            }
        }

        fn label(self) -> &'static str {
            match self {
                Self::Classified(RiskClass::R0) => "R0",
                Self::Classified(RiskClass::R1) => "R1",
                Self::Classified(RiskClass::R2) => "R2",
                Self::Classified(RiskClass::R3) => "R3",
                Self::Classified(RiskClass::R4) => "R4",
                Self::Classified(RiskClass::R5) => "R5",
                Self::Unclassified => "unclassified",
            }
        }
    }

    /// One policy row. `rule_id` is the stable identity that goes into the
    /// receipt; the human-readable reason is separate so reports can change
    /// without changing the identity of the rule that decided.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PolicyRule {
        pub rule_id: String,
        pub reason_code: String,
        pub priority: u32,
        pub min_caller: PolicyLevel,
        pub outcome: PolicyOutcome,
        risk: RuleRisk,
    }

    impl PolicyRule {
        pub fn risk_label(&self) -> &'static str {
            self.risk.label()
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PolicyManifest {
        pub policy_id: String,
        pub version: u64,
        pub digest: String,
        pub rules: Vec<PolicyRule>,
    }

    impl PolicyManifest {
        pub fn load(path: impl AsRef<Path>) -> Result<Self, PolicyError> {
            let path = path.as_ref();
            let raw = match std::fs::read_to_string(path) {
                Ok(raw) => raw,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                    return Err(PolicyError::Missing(path.display().to_string()));
                }
                Err(err) => {
                    return Err(PolicyError::Unreadable(
                        path.display().to_string(),
                        err.to_string(),
                    ));
                }
            };
            Self::parse(&raw)
        }

        pub fn lookup(path: impl AsRef<Path>, risk: ToolRisk) -> PolicyLookup {
            let manifest = match Self::load(path) {
                Ok(manifest) => manifest,
                Err(err) => return PolicyLookup::Unclassified(err.to_string()),
            };
            match manifest.resolve(risk) {
                Ok(rule) => PolicyLookup::Rule(PolicyRef::of(&manifest, rule)),
                Err(err) => PolicyLookup::Unclassified(err.to_string()),
            }
        }

        pub fn parse(raw: &str) -> Result<Self, PolicyError> {
            let parsed: RawManifest =
                toml::from_str(raw).map_err(|err| PolicyError::Parse(err.to_string()))?;
            if parsed.policy.id.trim().is_empty() {
                return Err(PolicyError::Invalid("policy.id", "empty".to_owned()));
            }
            if parsed.policy.version == 0 {
                return Err(PolicyError::Invalid("policy.version", "zero".to_owned()));
            }
            if parsed.rule.is_empty() {
                return Err(PolicyError::Invalid("rule", "empty".to_owned()));
            }

            let mut seen = BTreeSet::new();
            let mut rules = Vec::with_capacity(parsed.rule.len());
            for raw_rule in parsed.rule {
                if raw_rule.rule_id.trim().is_empty() {
                    return Err(PolicyError::Invalid("rule_id", "empty".to_owned()));
                }
                if raw_rule.reason_code.trim().is_empty() {
                    return Err(PolicyError::Invalid("reason_code", "empty".to_owned()));
                }
                if !seen.insert(raw_rule.rule_id.clone()) {
                    return Err(PolicyError::DuplicateRule(raw_rule.rule_id));
                }
                if raw_rule.priority == 0 {
                    return Err(PolicyError::Invalid("priority", "zero".to_owned()));
                }
                rules.push(PolicyRule {
                    rule_id: raw_rule.rule_id,
                    reason_code: raw_rule.reason_code,
                    priority: raw_rule.priority,
                    min_caller: raw_rule.min_caller,
                    outcome: raw_rule.verdict,
                    risk: RuleRisk::parse(&raw_rule.risk)?,
                });
            }

            Ok(Self {
                policy_id: parsed.policy.id,
                version: parsed.policy.version,
                digest: format!("{:x}", Sha256::digest(raw.as_bytes())),
                rules,
            })
        }

        pub fn embedded() -> Result<&'static Self, PolicyError> {
            static CELL: OnceLock<Result<PolicyManifest, String>> = OnceLock::new();
            match CELL.get_or_init(|| Self::parse(EMBEDDED_POLICY).map_err(|err| err.to_string())) {
                Ok(manifest) => Ok(manifest),
                Err(err) => Err(PolicyError::Embedded(err.clone())),
            }
        }

        /// Highest-priority row for a risk. Equal priorities are resolved
        /// `Deny > Ask > Allow`, as the contract requires.
        pub fn resolve(&self, risk: ToolRisk) -> Result<&PolicyRule, PolicyError> {
            self.rules
                .iter()
                .filter(|rule| rule.risk.matches(risk))
                .max_by_key(|rule| (rule.priority, rule.outcome.rank()))
                .ok_or_else(|| PolicyError::NoRule(format!("{risk:?}")))
        }

        pub fn resolve_for(
            &self,
            risk: ToolRisk,
            caller: PolicyLevel,
        ) -> Result<&PolicyRule, PolicyError> {
            let mut matching = self.rules.iter().filter(|rule| rule.risk.matches(risk));
            let mut selected: Option<&PolicyRule> = None;
            let mut ineligible: Option<&PolicyRule> = None;
            for rule in matching.by_ref() {
                if caller < rule.min_caller {
                    if ineligible.is_none_or(|current| {
                        (rule.priority, rule.outcome.rank())
                            > (current.priority, current.outcome.rank())
                    }) {
                        ineligible = Some(rule);
                    }
                    continue;
                }
                if selected.is_none_or(|current| {
                    (rule.priority, rule.outcome.rank())
                        > (current.priority, current.outcome.rank())
                }) {
                    selected = Some(rule);
                }
            }
            selected.ok_or_else(|| match ineligible {
                Some(rule) => PolicyError::InsufficientCaller {
                    rule_id: rule.rule_id.clone(),
                    required: rule.min_caller,
                    actual: caller,
                },
                None => PolicyError::NoRule(format!("{risk:?}")),
            })
        }

        pub fn resolve_id(&self, rule_id: &str) -> Option<&PolicyRule> {
            self.rules.iter().find(|rule| rule.rule_id == rule_id)
        }
    }

    /// The identity of the decision. Every write of a verdict carries this, so
    /// `verify` can ask which policy row authorised it and whether that row was
    /// in the checkpoint.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct PolicyRef {
        pub policy_id: String,
        pub version: u64,
        pub digest: String,
        pub rule_id: String,
        pub reason_code: String,
    }

    impl PolicyRef {
        pub fn of(manifest: &PolicyManifest, rule: &PolicyRule) -> Self {
            Self {
                policy_id: manifest.policy_id.clone(),
                version: manifest.version,
                digest: manifest.digest.clone(),
                rule_id: rule.rule_id.clone(),
                reason_code: rule.reason_code.clone(),
            }
        }
    }

    /// Outcome of resolving a risk against a manifest on disk. `Unclassified`
    /// is an explicit state for "no policy could be read", so a missing file
    /// can never be mistaken for an `Allow`.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum PolicyLookup {
        Rule(PolicyRef),
        Unclassified(String),
    }

    #[derive(Debug, Error, PartialEq, Eq)]
    pub enum PolicyError {
        #[error("policy parse: {0}")]
        Parse(String),
        #[error("policy field `{0}` is invalid: {1}")]
        Invalid(&'static str, String),
        #[error("duplicate rule_id `{0}`")]
        DuplicateRule(String),
        #[error("policy file `{0}` is missing")]
        Missing(String),
        #[error("policy file `{0}` is unreadable: {1}")]
        Unreadable(String, String),
        #[error("no policy rule for {0}")]
        NoRule(String),
        #[error("rule `{rule_id}` requires caller {required:?}, got {actual:?}")]
        InsufficientCaller {
            rule_id: String,
            required: PolicyLevel,
            actual: PolicyLevel,
        },
        #[error("embedded policy: {0}")]
        Embedded(String),
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const TWO_RULES: &str = r#"
[policy]
id = "test"
version = 1

[[rule]]
rule_id = "allow-r2"
reason_code = "allow"
priority = 1
risk = "R2"
min_caller = "L3Maintainer"
verdict = "allow"

[[rule]]
rule_id = "deny-r2"
reason_code = "deny"
priority = 2
risk = "R2"
min_caller = "L3Maintainer"
verdict = "deny"
"#;

        #[test]
        fn policy_valid_manifest_has_deterministic_id_and_digest() {
            let a = PolicyManifest::parse(TWO_RULES).expect("a");
            let b = PolicyManifest::parse(TWO_RULES).expect("b");
            assert_eq!(a.policy_id, "test");
            assert_eq!(a.policy_id, b.policy_id);
            assert_eq!(a.version, 1);
            assert_eq!(a.version, b.version);
            assert_eq!(a.digest, b.digest);
            // The digest is SHA-256 over the exact UTF-8 bytes, not a
            // re-serialisation of the parsed structure.
            assert_eq!(
                a.digest,
                format!("{:x}", Sha256::digest(TWO_RULES.as_bytes()))
            );
            assert_eq!(a.digest.len(), 64);
        }

        #[test]
        fn policy_duplicate_rule_id_is_a_typed_error() {
            let raw = r#"
[policy]
id = "test"
version = 1

[[rule]]
rule_id = "same"
reason_code = "a"
priority = 1
risk = "R0"
min_caller = "L0Local"
verdict = "allow"

[[rule]]
rule_id = "same"
reason_code = "b"
priority = 2
risk = "R1"
min_caller = "L2Contributor"
verdict = "allow"
"#;
            assert!(matches!(
                PolicyManifest::parse(raw),
                Err(PolicyError::DuplicateRule(id)) if id == "same"
            ));
        }

        #[test]
        fn policy_unknown_key_is_rejected() {
            let raw = TWO_RULES.replace("version = 1", "version = 1\nowner = \"me\"");
            assert!(matches!(
                PolicyManifest::parse(&raw),
                Err(PolicyError::Parse(_))
            ));
        }

        #[test]
        fn policy_unknown_risk_is_rejected() {
            let raw = TWO_RULES.replace("risk = \"R2\"", "risk = \"R9\"");
            assert!(matches!(
                PolicyManifest::parse(&raw),
                Err(PolicyError::Invalid("risk", value)) if value == "R9"
            ));
        }

        #[test]
        fn policy_unknown_level_is_rejected() {
            let raw = TWO_RULES.replace("min_caller = \"L3Maintainer\"", "min_caller = \"L9God\"");
            assert!(matches!(
                PolicyManifest::parse(&raw),
                Err(PolicyError::Parse(_))
            ));
        }

        #[test]
        fn policy_version_zero_is_rejected() {
            let raw = TWO_RULES.replace("version = 1", "version = 0");
            assert!(matches!(
                PolicyManifest::parse(&raw),
                Err(PolicyError::Invalid("policy.version", value)) if value == "zero"
            ));
        }

        #[test]
        fn policy_empty_id_is_rejected() {
            let raw = TWO_RULES.replace("id = \"test\"", "id = \"  \"");
            assert!(matches!(
                PolicyManifest::parse(&raw),
                Err(PolicyError::Invalid("policy.id", value)) if value == "empty"
            ));
        }

        #[test]
        fn policy_missing_file_is_unclassified_not_allow() {
            let path =
                std::env::temp_dir().join(format!("stellwerk-missing-policy-{}.toml", line!()));
            assert!(!path.exists(), "fixture path must stay absent: {path:?}");
            assert!(matches!(
                PolicyManifest::load(&path),
                Err(PolicyError::Missing(_))
            ));
            // R0 normally allows, so a missing policy turning into `Allow`
            // would be exactly the silent default the ADR forbids.
            let lookup = PolicyManifest::lookup(&path, ToolRisk::Classified(RiskClass::R0));
            assert!(
                matches!(lookup, PolicyLookup::Unclassified(_)),
                "missing policy must be Unclassified, never Allow"
            );
        }

        #[test]
        fn policy_resolve_prefers_priority_then_deny() {
            let manifest = PolicyManifest::parse(TWO_RULES).expect("policy");
            let rule = manifest
                .resolve(ToolRisk::Classified(RiskClass::R2))
                .expect("rule");
            assert_eq!(rule.rule_id, "deny-r2");
        }

        #[test]
        fn policy_resolve_for_rejects_caller_below_rule_minimum() {
            let manifest = PolicyManifest::parse(TWO_RULES).expect("policy");
            let rule = manifest
                .resolve_for(
                    ToolRisk::Classified(RiskClass::R2),
                    PolicyLevel::L3Maintainer,
                )
                .expect("rule");
            assert_eq!(rule.rule_id, "deny-r2");
            let denied = manifest
                .resolve_for(
                    ToolRisk::Classified(RiskClass::R2),
                    PolicyLevel::L2Contributor,
                )
                .expect_err("caller below minimum");
            assert!(matches!(
                denied,
                PolicyError::InsufficientCaller {
                    rule_id,
                    required: PolicyLevel::L3Maintainer,
                    actual: PolicyLevel::L2Contributor,
                } if rule_id == "deny-r2"
            ));
        }

        #[test]
        fn policy_embedded_manifest_covers_every_risk() {
            let manifest = PolicyManifest::embedded().expect("embedded policy");
            for risk in [
                ToolRisk::Classified(RiskClass::R0),
                ToolRisk::Classified(RiskClass::R1),
                ToolRisk::Classified(RiskClass::R2),
                ToolRisk::Classified(RiskClass::R3),
                ToolRisk::Classified(RiskClass::R4),
                ToolRisk::Classified(RiskClass::R5),
                ToolRisk::Unclassified,
            ] {
                manifest.resolve(risk).expect("rule");
            }
        }

        #[test]
        fn policy_digest_changes_when_policy_changes() {
            let a = PolicyManifest::parse(TWO_RULES).expect("a");
            let b =
                PolicyManifest::parse(&TWO_RULES.replace("version = 1", "version = 2")).expect("b");
            assert_ne!(a.digest, b.digest);
            assert_ne!(a.version, b.version);
        }
    }
}

use crate::events::now_rfc3339;
use crate::evidence::{evidence_status, EvidenceEntry, EvidenceLedger, EvidenceStatus};
use crate::m5::sandbox_bwrap::Sandbox;
use serde_json::Value;
use sha2::{Digest, Sha256};
use stellwerk_core::contract::{
    DataClass, Event, EventRisk, ModelBinding, PolicyLevel, TaskSpec, TaskStatus,
};
use stellwerk_gateway::gate::{decide, CallRequest};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::EventStore;
use thiserror::Error;

/// Call resolution — REEXPORT verdict gate, not the second announcement: translation
/// Between two types, it would eventually bring `unwrap_or(R0)` (Law 6).
pub use stellwerk_gateway::gate::Verdict as CallVerdict;

/// Refusal of the early runner: `Spawn` (nothing to run) and `MalformedLine` (non-JSON line) — different reasons.
#[derive(Debug, Error)]
pub enum RunnerError {
    #[error("worker `{program}` did not start: {source}")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
    /// Number and text are mandatory: 'broken line somewhere' is not investigated, but silent
    /// Line skip — this is a lost step, indistinguishable from a run without a step.
    #[error("line {line_no} of the worker stream is not a JSON event: {line:?}")]
    MalformedLine { line_no: u32, line: String },
}

#[derive(Debug)]
pub struct RunRequest {
    pub spec: TaskSpec,
    pub model: ModelBinding,
    pub sandbox: Sandbox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOutcome {
    pub stop_reason: StopReason,
    pub tool_steps: u32,
    pub turns: u32,
    /// Input tokens together with the cache — three counters `validity_gate.py:81-83`.
    pub total_input_tokens: u64,
    pub verdict: Verdict,
}

/// Why did the worker stop. `Error`/`Timeout`/`Aborted` - is not the same as `Stop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// The model has reached the end of the task.
    Stop,
    /// Provider or runtime crashed.
    Error,
    /// The run did not fit within the allocated time.
    Timeout,
    /// The run was interrupted by an external requirement.
    Aborted,
    /// The provider did not report the reason for the stop. Observed fact, not our misunderstanding:
    /// `Stop` It means 'the flow declared success', and silence at code 0 is not the same thing
    /// (Law 6).
    Unreported,
}

/// Facts of the process from which the cause of the stop is inferred. A separate structure, not
/// three positional parameters: the call will stand in the body of the launch, where haste is usual
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StopFacts {
    /// The timeout has triggered.
    pub timed_out: bool,
    pub exit_code: i32,
    /// What the provider named in the stream, if it named.
    pub named: Option<StopReason>,
}

/// Reason for stopping from the facts of the process. The order is mandatory and goes from our observation
/// to the outside: timeout overrides the return code, the return code — the provider's word. Killed
/// A run is never successful by us, even if the process was able to return 0.
pub fn stop_reason_from(facts: StopFacts) -> StopReason {
    if facts.timed_out {
        return StopReason::Timeout;
    }
    if facts.exit_code != 0 {
        return StopReason::Error;
    }
    // No timeout, no failure, no name: it's impossible to say 'model arrived' here, as `Stop`
    // That is exactly this. Insert it - it's a fabricated default, prohibited by law 6.
    facts.named.unwrap_or(StopReason::Unreported)
}

/// Gate verdict: is the run valid or not - and WHY not. Not `gate::Verdict` from gateway:
/// There is a call approval here, but here - it's about the run quality.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Valid,
    /// The stop did not pass `GATE_REQUIRE_STOP_OK`: there is no run as such.
    InvalidLoop,
    /// No steps of the tool: the model only spoke, did not act.
    InvalidNoToolSteps,
    /// Threshold is lower than the number of runs `GATE_REQUIRE_TURNS`: suspiciously short run
    InvalidTooFewTurns,
}

/// Accumulated flow analysis — counters from which it is collected `RunOutcome`. `stop_reason`
/// — `Option`: 'provider did not name the reason' does not mean anything `Stop`, no `Error` (Law 6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Progress {
    pub tool_steps: u32,
    pub turns: u32,
    pub total_input_tokens: u64,
    pub stop_reason: Option<StopReason>,
    /// Number of lines parsed, starting from one. The field is closed: the bit number of the broken line is issued together with
    /// it, and it cannot be faked by hand — otherwise the investigation will go in the wrong direction
    lines_seen: u32,
}

impl Progress {
    /// Parse one line of the stream. An empty line is not an event. Not-JSON is not «not
    /// event, and `MalformedLine` with number and text: run, lost step,
    /// indistinguishable from a run without a step (law 6).
    pub fn absorb(&mut self, line: &str) -> Result<(), RunnerError> {
        self.lines_seen += 1;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let event: Value =
            serde_json::from_str(trimmed).map_err(|_| RunnerError::MalformedLine {
                line_no: self.lines_seen,
                line: line.to_string(),
            })?;
        self.count(&event);
        Ok(())
    }

    /// Read the stream to the end. Replaceable source: test does not call the real Pi.
    /// Line numbering — here, in `absorb`: otherwise, "line N" would mean different things when parsed individually and when parsed as a stream.
    /// things when parsed individually and when parsed as a stream.
    pub fn drain(&mut self, source: &mut impl EventSource) -> Result<(), RunnerError> {
        while let Some(line) = source.next_line() {
            self.absorb(&line)?;
        }
        Ok(())
    }

    /// Counters from one event. Donor sets — measured on canary, not selected:
    /// Gate counts step by `tool_execution_start` (40) and the run `message_end` (77), whereas
    /// the end of the run is only 35. Count both counters by `turn_end` — count the same thing twice.
    fn count(&mut self, event: &Value) {
        match event.get("type").and_then(Value::as_str) {
            Some("tool_execution_start") => self.tool_steps += 1,
            Some("message_end") => self.turns += 1,
            // `turn_end` step does not give — the only remaining donor: reason for stopping
            // and usage. The axis of reasons has already coincided with the gate and remains untouched.
            Some("turn_end") => {
                self.take_stop(event);
                self.take_usage(event);
            }
            // The type we do not model — is not an error: the format of the stream expands,
            // and extra event should not drop the run.
            _ => {}
        }
    }

    /// `message.stopReason` — the only source «why stopped». The name, which
    /// we do not know, — NOT «normal stop»: such an answer is not present in the model, and substituting
    /// `Stop` would require inventing a solution from the provider. No reasons — remains `None`.
    fn take_stop(&mut self, event: &Value) {
        let Some(named) = event.pointer("/message/stopReason").and_then(Value::as_str) else {
            return;
        };
        if let Some(reason) = stop_reason_of(named) {
            self.stop_reason = Some(reason);
        }
    }

    /// `message.usage` on `turn_end` — context donor in the gate (`validity_gate.py:81-83`).
    /// Read `event.usage` from `message_update` — another set of donors: on canary this
    /// 1 105 242 vs 655 622, and the difference is not in arithmetic, but in what is added.
    fn take_usage(&mut self, event: &Value) {
        if let Some(usage) = event.pointer("/message/usage") {
            self.total_input_tokens += usage_total(usage);
        }
    }
}

/// Three counters `validity_gate.py:81-83`. Counter, which does not exist, is zero: usage comes
/// partial object, and the missing key should not drop the parsing.
fn usage_total(usage: &Value) -> u64 {
    ["input", "cacheRead", "cacheWrite"]
        .iter()
        .filter_map(|key| usage.get(*key).and_then(Value::as_u64))
        .sum()
}

/// Name of the reason from Pi. What is not named - there is none: `Timeout` runner learns from its own
/// hours, not from the flow, and it cannot be substituted here.
fn stop_reason_of(named: &str) -> Option<StopReason> {
    match named {
        "stop" => Some(StopReason::Stop),
        "error" => Some(StopReason::Error),
        "aborted" => Some(StopReason::Aborted),
        _ => None,
    }
}

pub trait EventSource {
    fn next_line(&mut self) -> Option<String>;
}

/// Verdict on accumulated run. Thresholds — from `scripts/worker/dispatch.conf:73–75`
/// (`GATE_REQUIRE_STOP_OK`, `GATE_REQUIRE_TOOL_STEPS`, `GATE_REQUIRE_TURNS`); defaults
/// 1/1/1 signify: clean stop, step exists, more than one step.
///
/// Order of checks — as in `validity_gate.py`: first run, then its
/// content. Each reason — its own state; collapsed into «invalid» error
/// indistinguishable from invalidity by any other (Law 6).
pub fn verdict_for(stop: StopReason, tool_steps: u32, turns: u32) -> Verdict {
    if gate("GATE_REQUIRE_STOP_OK") > 0 && stop != StopReason::Stop {
        return Verdict::InvalidLoop;
    }
    let min_steps = gate("GATE_REQUIRE_TOOL_STEPS");
    if min_steps > 0 && tool_steps < min_steps {
        return Verdict::InvalidNoToolSteps;
    }
    // Threshold = «there must be MORE than this», not «not less than": at 1
    // rejected run=1, exactly as `turns < 2` in validity_gate.py.
    let min_turns = gate("GATE_REQUIRE_TURNS");
    if min_turns > 0 && turns <= min_turns {
        return Verdict::InvalidTooFewTurns;
    }
    Verdict::Valid
}

/// Gate threshold from environment — under the same names as in `dispatch.conf`, to threshold
/// not diverge from the dispatcher. Unreadable value — built-in threshold, not "check
/// "disabled": broken setting must harden gate, not issue `Valid`.
fn gate(name: &str) -> u32 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse().ok())
        .unwrap_or(1)
}

/// Tool call: everything, runner is obligated to ask permission.
#[derive(Debug, Clone)]
pub struct Call {
    pub tool: String,
    pub module: String,
    /// Claimed risk. Does not affect resolution: effective risk takes
    /// from trusted registry `authorize`, the self-declaration is left to test
    /// They could prove her insignificance (Law 6). The field is read only here,
    /// Tests and in old calling, and no path of solution uses it.
    pub risk: ToolRisk,
    pub data: DataClass,
    pub model: ModelBinding,
    /// Is there anyone to ask the question. `false` — non-interactive run, and absence
    /// the response must be stated `Suspended`, not silently `Allow` (In4).
    pub interactive: bool,
}

/// The registry of risks is the only source of effective risk on the production path.
/// An error in the registry or the absence of an entry is not a reason to substitute `R0`.
pub trait RiskRegistry: Send + Sync {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError>;
}

/// Gate solution with applied risk from trusted registry.
#[derive(Debug, Clone)]
pub struct GateDecision {
    pub risk: ToolRisk,
    pub verdict: CallVerdict,
    /// Identity of the policy row that produced this decision. `None` means the
    /// decision could not be tied to a rule; `run_once` refuses to write such a
    /// verdict rather than produce an unattributable receipt.
    pub policy: Option<PolicyRef>,
}

/// Call solution: the only question of the runner to the permissions layer. Body — assembly
/// request from TRUSTED registry and context session and one call `decide`.
///
/// `call.risk` not read: earlier exactly copying self-declaration into request
/// The decision was based on the effective risk from the source, and the solution agreed with
/// the announcement, not the registry. The error in the registry is a refusal DO execution; the absence
/// of entry (`Unclassified`) resolves `decide` by general policy, not `R0`- silence.
pub fn authorize(call: &Call, caller: PolicyLevel, registry: &dyn RiskRegistry) -> GateDecision {
    let applied = match registry.risk_of(&call.tool, &call.module) {
        Ok(risk) => risk,
        Err(err) => {
            let policy = PolicyManifest::embedded().ok().and_then(|manifest| {
                manifest
                    .resolve_id("registry-refused")
                    .map(|rule| PolicyRef::of(manifest, rule))
            });
            return GateDecision {
                risk: ToolRisk::Unclassified,
                verdict: CallVerdict::Deny {
                    reason: format!(
                        "registry_refused: tool `{}`/`{}` is not allowed by the trusted registry: {err}",
                        call.tool, call.module
                    ),
                },
                policy,
            };
        }
    };
    let request = CallRequest {
        tool: call.tool.clone(),
        module: call.module.clone(),
        risk: applied,
        caller,
        data: call.data,
        model: call.model.clone(),
        interactive: call.interactive,
    };
    let manifest = match PolicyManifest::embedded() {
        Ok(manifest) => manifest,
        Err(err) => {
            return GateDecision {
                risk: applied,
                verdict: CallVerdict::Deny {
                    reason: format!("policy_unavailable: {err}"),
                },
                policy: None,
            };
        }
    };
    let (policy, insufficient) = match manifest.resolve_for(applied, caller) {
        Ok(rule) => (Some(PolicyRef::of(manifest, rule)), None),
        Err(PolicyError::InsufficientCaller { .. }) => {
            let rule = match manifest.resolve(applied) {
                Ok(rule) => rule,
                Err(err) => {
                    return GateDecision {
                        risk: applied,
                        verdict: CallVerdict::Deny {
                            reason: format!("policy_unavailable: {err}"),
                        },
                        policy: None,
                    };
                }
            };
            (Some(PolicyRef::of(manifest, rule)), Some(rule))
        }
        Err(err) => {
            return GateDecision {
                risk: applied,
                verdict: CallVerdict::Deny {
                    reason: format!("policy_unavailable: {err}"),
                },
                policy: None,
            };
        }
    };

    let verdict = decide(&request);
    if let Some(rule) = insufficient {
        if !matches!(verdict, CallVerdict::Deny { .. }) {
            return GateDecision {
                risk: applied,
                verdict: CallVerdict::Deny {
                    reason: format!(
                        "policy_denied: rule `{}` requires caller {:?}, got {caller:?}",
                        rule.rule_id, rule.min_caller
                    ),
                },
                policy,
            };
        }
    }

    GateDecision {
        risk: applied,
        verdict,
        policy,
    }
}

/// Where does the stop lead. The question is only for `Ask`, therefore only he
/// allows `AwaitingHumanValidation`. `Suspended` — 'to ask someone' — remains
/// as a separate state of pause and does not become waiting for a solution: silence is not
/// becomes neither a resolution nor a question (law 6).
///
/// `None` — the verdict of the run does not stop. Not `unwrap_or(TaskStatus::Suspended)`:
/// An inapplicable verdict should not silently appear as a deliberate pause.
pub fn suspension_status(verdict: &CallVerdict) -> Option<TaskStatus> {
    match verdict {
        CallVerdict::Ask => Some(TaskStatus::AwaitingHumanValidation),
        CallVerdict::Suspended => Some(TaskStatus::Suspended),
        CallVerdict::Allow | CallVerdict::Deny { .. } => None,
    }
}

/// The same question, but taking into account the actual status of the task: `from` — that which
/// reads from the store, not a fabricated state.
///
/// `Ask` leads to the person only when the contract permits it; otherwise
/// remains a pause. Direct `Running -> AwaitingHumanValidation` is prohibited, therefore
/// from `Running` the first step is — `Suspended`, and the second — `AwaitingHumanValidation`.
/// `Allow`/`Deny` runs are not paused. `None` here means «legitimate»,
/// there is no step», not a silent pause: an inapplicable verdict should not look like
/// conscious `Suspended`.
pub fn suspension_status_from(from: TaskStatus, verdict: &CallVerdict) -> Option<TaskStatus> {
    match verdict {
        CallVerdict::Ask => {
            if from.can_transition_to(TaskStatus::AwaitingHumanValidation) {
                Some(TaskStatus::AwaitingHumanValidation)
            } else if from.can_transition_to(TaskStatus::Suspended) {
                Some(TaskStatus::Suspended)
            } else {
                None
            }
        }
        CallVerdict::Suspended => from
            .can_transition_to(TaskStatus::Suspended)
            .then_some(TaskStatus::Suspended),
        CallVerdict::Allow | CallVerdict::Deny { .. } => None,
    }
}

/// Resume after human validation: `HumanValidated` returns only
/// for writing belonging to THIS task. `entries(task_id)` is not considered a filter —
/// implementation may return more (flowing ledger), so foreign records
/// are discarded here. Otherwise, validation of another task would resume,
/// which a person has not seen.
pub fn resume_after_human_validation(ledger: &dyn EvidenceLedger, task_id: &str) -> EvidenceStatus {
    let chain: Vec<EvidenceEntry> = ledger
        .entries(task_id)
        .into_iter()
        .filter(|entry| entry.task_id == task_id)
        .collect();
    evidence_status(&chain)
}

// --- M4/packet-05: vertical slice — the solution must reach to what will happen ---

/// Attempt to call: what is going to be called, where and with what authorities.
///
/// Separate from `RunRequest` (M2-09) entity: run makes MANY calls, and one
/// `RunRequest` try doesn't work — `task_id` would have to drag into the specification
/// run, but can't write the check.
#[derive(Debug, Clone)]
pub struct CallAttempt {
    pub task_id: String,
    pub call: Call,
    pub caller: PolicyLevel,
    pub workspace_ref: String,
}

/// Result of one call: output of the working area. Output bodies in the check do not go — only hash
/// (packet 06), and therefore nothing else besides the text itself.
#[derive(Debug, Clone)]
pub struct ExecOutcome {
    pub output: String,
}

/// Workplace failure. Newtype over foreign text, not the list of reasons: the inventory of that,
/// As a foreign client falls, it would become a second source of truth about itself.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct WorkerError(pub String);

/// Refusal of passage. As a separate state, not `Allow`: fallen call, reported
/// success, indistinguishable from having occurred. The reason must be named — otherwise a failure
/// nothing to investigate.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct RunError(pub String);

/// Launch shot. `spawned()` separated from `EventStore` intentionally: 'worker not called'
/// otherwise it would have to check for the absence of an event, and the absence of an event
/// is indistinguishable from 'event forgotten to record' — and such a test would pass when silent
/// runner, that is, did not check anything.
pub trait Worker {
    /// Call the tool. Future instead `async fn`: in public trait `async fn` not
    /// allows to set `Send`, and ADR-0001 resolves exactly this ambiguity; `ToolBackend` in
    /// gateway is declared similarly.
    fn exec(
        &self,
        workspace_ref: &str,
        call: &Call,
    ) -> Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + '_>>;

    /// How many times has the worker actually been run, including failed runs.
    fn spawned(&self) -> usize;

    /// Trusted risk registry used for decision-making.
    fn registry(&self) -> &dyn RiskRegistry;
}

/// One pass: decision → run or refusal → check.
///
/// Check is written on EVERY call, including forbidden ones: a call without a trace is indistinguishable from
/// unprecedented, and 'quiet' attempts disappear from the investigation.
///
/// `async`, not `pub fn`: `Worker::exec` and `EventStore::append` asynchronous, and
/// synchronous signature would not have waited for either of them.
///
/// `&impl EventStore`, and NOT `&dyn EventStore`, as in the package: trait returns
/// `impl Future`, and such a method does not fit into vtable — `&dyn EventStore` not
/// compiles entirely (ADR-0001 selected `impl Future` for explicit `Send`).
/// GREEN M4/packet-06: solution → receipt on ANY call → start only when `Allow`.
pub async fn run_once(
    attempt: &CallAttempt,
    worker: &dyn Worker,
    store: &impl EventStore,
) -> Result<CallVerdict, RunError> {
    run_once_signed(attempt, worker, store, None).await
}

/// Same as [`run_once`], optionally embedding `kid` + Ed25519 signature into
/// every `run.call` receipt when a signer is supplied.
pub async fn run_once_signed(
    attempt: &CallAttempt,
    worker: &dyn Worker,
    store: &impl EventStore,
    signer: Option<&crate::receipt::ReceiptSigningKey>,
) -> Result<CallVerdict, RunError> {
    let decision = authorize(&attempt.call, attempt.caller, worker.registry());
    let policy = decision.policy.clone();
    ensure_policy_checkpoint(store, &attempt.task_id, policy.as_ref()).await?;
    match decision.verdict {
        CallVerdict::Allow => match worker.exec(&attempt.workspace_ref, &attempt.call).await {
            Ok(outcome) => {
                let digest = format!("{:x}", Sha256::digest(outcome.output.as_bytes()));
                record(
                    store,
                    attempt,
                    decision.risk,
                    policy.as_ref(),
                    RecordOutcome {
                        status: CallStatus::Succeeded,
                        reason: None,
                        output_sha256: Some(&digest),
                    },
                    signer,
                )
                .await?;
                Ok(CallVerdict::Allow)
            }
            Err(failure) => {
                let cause = failure.0;
                match record(
                    store,
                    attempt,
                    decision.risk,
                    policy.as_ref(),
                    RecordOutcome {
                        status: CallStatus::Failed,
                        reason: Some(&cause),
                        output_sha256: None,
                    },
                    signer,
                )
                .await
                {
                    Ok(()) => Err(RunError(cause)),
                    Err(unwritten) => Err(RunError(format!(
                        "failure check not recorded: {unwritten}; failure cause: {cause}"
                    ))),
                }
            }
        },
        CallVerdict::Deny { reason } => {
            record(
                store,
                attempt,
                decision.risk,
                policy.as_ref(),
                RecordOutcome {
                    status: CallStatus::Denied,
                    reason: Some(&reason),
                    output_sha256: None,
                },
                signer,
            )
            .await?;
            // Refusal is sent to quarantine as a separate record: check `run.call` says
            // "call failed", but quarantine — "its artifact will not become"
            // "Candidate" with their reason. Merging them would mean losing one
            // from two states.
            quarantine(store, attempt, decision.risk, &reason).await?;
            Ok(CallVerdict::Deny { reason })
        }
        CallVerdict::Suspended => {
            record(
                store,
                attempt,
                decision.risk,
                policy.as_ref(),
                RecordOutcome {
                    status: CallStatus::Suspended,
                    reason: Some(NOBODY_TO_ASK),
                    output_sha256: None,
                },
                signer,
            )
            .await?;
            Ok(CallVerdict::Suspended)
        }
        CallVerdict::Ask => {
            record(
                store,
                attempt,
                decision.risk,
                policy.as_ref(),
                RecordOutcome {
                    status: CallStatus::Asked,
                    reason: Some(ANSWER_PENDING),
                    output_sha256: None,
                },
                signer,
            )
            .await?;
            Ok(CallVerdict::Ask)
        }
    }
}

/// Outcome of the run revival: proofs decide whether to launch the worker at all.
/// `Proceeded` carries the verdict `run_once`, and the other options mean that the launch
/// Failed: Already accepted by a person, still waiting for his decision or evidence
/// Refuted. Dumping them with "continued" would mean issuing silence as resolution
/// (Law 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeOutcome {
    /// A person has already accepted the result of this task: a restart is not needed.
    AlreadyHumanValidated,
    /// An attestation exists, but a person's decision is absent: the run is waiting for him.
    AwaitingHumanValidation,
    /// Proof of this task is refuted by a person: run is prohibited, and this
    /// is not 'continued'. Refutation does not merge with the failure of the run.
    Refuted,
    /// Nothing to present: the run is continuing and issuing a verdict `run_once`.
    Proceeded(CallVerdict),
}

/// Resume the run considering the status of the proof: decision is taken BEFORE
/// start the worker, not after. `HumanValidated`/`AwaitingHumanValidation`
/// return without calling the worker; `Unattested` — the only path to `run_once`.
///
/// Status is taken from `resume_after_human_validation`there it is where the check lives, that
/// human `Validation` belongs to THIS task. Its own, weaker check
/// here it would allow foreign validation in resumption.
pub async fn run_once_resuming(
    attempt: &CallAttempt,
    worker: &dyn Worker,
    store: &impl EventStore,
    ledger: &dyn EvidenceLedger,
) -> Result<ResumeOutcome, RunError> {
    match resume_after_human_validation(ledger, &attempt.task_id) {
        EvidenceStatus::HumanValidated => Ok(ResumeOutcome::AlreadyHumanValidated),
        EvidenceStatus::AwaitingHumanValidation => Ok(ResumeOutcome::AwaitingHumanValidation),
        // Refuted checked here DO `Unattested` (V2-07c): refuted chain
        // should not fail in launch as "nothing to present".
        EvidenceStatus::Refuted => Ok(ResumeOutcome::Refuted),
        EvidenceStatus::Unattested => {
            let verdict = run_once(attempt, worker, store).await?;
            Ok(ResumeOutcome::Proceeded(verdict))
        }
    }
}

/// Result of passing through requested calls. "Reached the end" and "stopped" — different
/// states (law 6), so this is a variant, not the vector length.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatedPass {
    /// Packet fully processed, each call is allowed and executed.
    Completed(Vec<CallVerdict>),
    /// Progress stopped by the first non-`Allow`: vector — processed prefix,
    /// last element — the stopping verdict, the packet tail was not requested.
    Blocked(Vec<CallVerdict>),
}

/// Loop through requested calls: decisions are issued one by one through `run_once`
/// (decision — until the effect, the effect gives only `Allow`).
///
/// First not-`Allow` (`Ask`/`Suspended`/`Deny`, including when the channel is interrupted
/// the registry) is recorded in the receipt and completes the passage - the packet tail is not requested:
/// it is not executed, not approved and does not appear in the flow. Continue after response on
/// `Ask` — a new model step, not a repeat of the tail.
///
/// `Err` — failure of effect or recording of check, not gate refusal: refusal — separate
/// state-verdict.
pub async fn run_gated(
    attempts: &[CallAttempt],
    worker: &dyn Worker,
    store: &impl EventStore,
) -> Result<GatedPass, RunError> {
    let mut verdicts = Vec::new();
    for attempt in attempts {
        let verdict = run_once(attempt, worker, store).await?;
        let allowed = matches!(verdict, CallVerdict::Allow);
        verdicts.push(verdict);
        if !allowed {
            return Ok(GatedPass::Blocked(verdicts));
        }
    }
    Ok(GatedPass::Completed(verdicts))
}

/// State of call check. Five different facts, not "worked / not worked":
/// "prohibited by policy", "no one responded", "question asked", "occurred" and "failed"
/// are required to differ in the flow, otherwise the investigation will not distinguish between refusal and silence
/// (V4, law 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CallStatus {
    Denied,
    Suspended,
    /// Question posed, no answer: `Ask` has reached the layer that is unable to respond.
    Asked,
    Succeeded,
    Failed,
}

impl CallStatus {
    /// Name of the state in the payload of a check. Each one is on its own line: merged "invalid" is not
    /// parsed, and a check without parsing is just another entry in the stream.
    fn name(self) -> &'static str {
        match self {
            CallStatus::Denied => "Denied",
            CallStatus::Suspended => "Suspended",
            CallStatus::Asked => "Asked",
            CallStatus::Succeeded => "Succeeded",
            CallStatus::Failed => "Failed",
        }
    }
}

/// Reason `Suspended` is explicitly named: an empty reason would be read as "reason not
/// found", and this is another state (Law 6).
const NOBODY_TO_ASK: &str =
    "nobody to ask: this pass is non-interactive and there is no answer channel";

/// Reason `Ask`: question is posed, but it is impossible to resolve it in this run. Interactive
/// path is not available, and until it `Ask` remains a fact, not a quiet one `Allow`.
const ANSWER_PENDING: &str =
    "question asked, no answer received: no answer channel is available in this pass";

/// Write `policy.checkpoint` before the first check of the task. Repeat call with the same
/// one `policy_id`/`version`/`digest` — no-op; other — refusal, not overwrite
/// policies for already issued solutions.
pub async fn ensure_policy_checkpoint(
    store: &impl EventStore,
    task_id: &str,
    policy: Option<&PolicyRef>,
) -> Result<(), RunError> {
    let policy = policy.ok_or_else(|| {
        RunError("policy identity missing: refusing to run without a policy checkpoint".to_owned())
    })?;
    let events = store
        .list_by_task(task_id)
        .await
        .map_err(|err| RunError(format!("policy not read: {err}")))?;
    let checkpoints: Vec<&Event> = events
        .iter()
        .filter(|event| event.event_type == policy::POLICY_CHECKPOINT_EVENT)
        .collect();
    if checkpoints.len() > 1 {
        return Err(RunError(format!(
            "policy_checkpoint_multiple: task `{task_id}` has more than one policy checkpoint"
        )));
    }
    if let Some(checkpoint) = checkpoints.first() {
        let matches = checkpoint
            .payload
            .get("policy_id")
            .is_some_and(|value| value == &policy.policy_id)
            && checkpoint
                .payload
                .get("policy_version")
                .is_some_and(|value| *value == policy.version.to_string())
            && checkpoint
                .payload
                .get("policy_digest")
                .is_some_and(|value| value == &policy.digest);
        if matches {
            return Ok(());
        }
        return Err(RunError(format!(
            "policy_checkpoint_mismatch: task `{task_id}` has already run under a different policy"
        )));
    }

    let mut payload = BTreeMap::new();
    payload.insert("task_id".to_owned(), task_id.to_owned());
    payload.insert("policy_id".to_owned(), policy.policy_id.clone());
    payload.insert("policy_version".to_owned(), policy.version.to_string());
    payload.insert("policy_digest".to_owned(), policy.digest.clone());
    let event = Event {
        id: crate::events::event_id(task_id, 0, policy::POLICY_CHECKPOINT_EVENT),
        source: stellwerk_core::contract::EventSource::System,
        event_type: policy::POLICY_CHECKPOINT_EVENT.to_owned(),
        actor: "policy".to_owned(),
        workspace: None,
        risk: EventRisk::NotApplicable,
        payload,
        ts: now_rfc3339(),
    };
    store
        .append(event)
        .await
        .map_err(|err| RunError(format!("policy.checkpoint not written: {err}")))
}

/// Check for one call: the only place where the runner writes the event of the stream.
///
/// Keys of payload are named here, not in the test: the test, which invents the schema, would have made
/// the next packet repeat it again, and the two schemas would have diverged silently.
///
/// `reason` and `output_sha256` — `Option`: to the state, which has nothing to put there,
/// no fields. An empty line would mean "not counted," and honest `Succeeded` would be
/// indistinguishable from incomplete (law 6).
struct RecordOutcome<'a> {
    status: CallStatus,
    reason: Option<&'a str>,
    output_sha256: Option<&'a str>,
}

async fn record(
    store: &impl EventStore,
    attempt: &CallAttempt,
    applied_risk: ToolRisk,
    policy: Option<&PolicyRef>,
    outcome: RecordOutcome<'_>,
    signer: Option<&crate::receipt::ReceiptSigningKey>,
) -> Result<(), RunError> {
    let RecordOutcome {
        status,
        reason,
        output_sha256,
    } = outcome;
    let policy = policy.ok_or_else(|| {
        RunError("policy identity missing: refusing to write a verdict without rule_id".to_owned())
    })?;
    let mut payload: BTreeMap<String, String> = BTreeMap::new();
    payload.insert(
        "receipt_version".to_owned(),
        "stellwerk.receipt.v2".to_owned(),
    );
    payload.insert("policy_id".to_owned(), policy.policy_id.clone());
    payload.insert("policy_version".to_owned(), policy.version.to_string());
    payload.insert("policy_digest".to_owned(), policy.digest.clone());
    payload.insert("rule_id".to_owned(), policy.rule_id.clone());
    payload.insert("reason_code".to_owned(), policy.reason_code.clone());
    payload.insert("task_id".to_owned(), attempt.task_id.clone());
    payload.insert("tool".to_owned(), attempt.call.tool.clone());
    payload.insert("module".to_owned(), attempt.call.module.clone());
    payload.insert("caller".to_owned(), format!("{:?}", attempt.caller));
    payload.insert("status".to_owned(), status.name().to_owned());
    payload.insert("interactive".to_owned(), "false".to_owned());
    if let ToolRisk::Classified(class) = applied_risk {
        payload.insert("risk".to_owned(), format!("{class:?}"));
    }
    if let Some(reason) = reason {
        payload.insert("reason".to_owned(), reason.to_owned());
    }
    if let Some(digest) = output_sha256 {
        payload.insert("output_sha256".to_owned(), digest.to_owned());
    }
    let existing = store
        .list_by_task(&attempt.task_id)
        .await
        .map_err(|err| RunError(format!("checks not read: {err}")))?;
    let seq = existing
        .iter()
        .filter(|event| event.event_type == crate::receipt::CALL_EVENT)
        .count() as u64;
    let prev_receipts = crate::receipt::chain(&existing)
        .map_err(|err| RunError(format!("receipt chain before signing: {err}")))?;
    let prev = crate::receipt::chain_tail(&prev_receipts);
    let mut event = Event {
        id: crate::events::event_id(&attempt.task_id, seq, crate::receipt::CALL_EVENT),
        source: stellwerk_core::contract::EventSource::System,
        event_type: "run.call".to_owned(),
        actor: match status {
            CallStatus::Succeeded | CallStatus::Failed => attempt.call.module.clone(),
            CallStatus::Denied | CallStatus::Suspended | CallStatus::Asked => "policy".to_owned(),
        },
        workspace: Some(attempt.workspace_ref.clone()),
        risk: column_risk(applied_risk),
        payload,
        ts: now_rfc3339(),
    };
    if let Some(signer) = signer {
        crate::receipt::sign_call_event(&mut event, &prev, signer)
            .map_err(|err| RunError(format!("receipt signature not attached: {err}")))?;
    }
    store
        .append(event)
        .await
        .map_err(|err| RunError(format!("check not written: {err}")))
}

/// Type of quarantine event. Separate from `run.call`: a rejected run should not
/// be read as a successful call, but its artifact — as a successful candidate.
const QUARANTINE_EVENT: &str = "run.quarantine";

/// Storage period of quarantine record in seconds: seven days. The final and clear,
/// but the expiration — only a state, not a reason to delete the proof of rejection.
pub const QUARANTINE_RETENTION_SECS: u64 = 7 * 24 * 60 * 60;

/// State of the quarantine record at the time of reading. `Expired` The record remains visible:
/// The deletion by timer would destroy the evidence of refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuarantineState {
    Active,
    Expired,
}

/// Quarantine record: rejected run, reason for rejection and explicit facts of storage period.
/// Append-only — record is not deleted or overwritten; it is read separately from
/// regular checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantineRecord {
    pub task_id: String,
    pub tool: String,
    pub module: String,
    /// Reason for refusal. A reason for refusal cannot be empty: a record without it — is quarantine,
    /// and lost refusal (Law 6).
    pub reason: String,
    /// When the record is created, epoch-seconds.
    pub recorded_at_secs: u64,
    /// When the retention period expires, epoch-seconds.
    pub expires_at_secs: u64,
    /// Active or expired at the moment of reading; the record is present in both cases.
    pub state: QuarantineState,
}

/// Current moment in epoch-seconds. Clock error - explicit refusal, not zero time:
/// `unwrap_or(0)` I would do any record "expired since 1970".
fn current_epoch_secs() -> Result<u64, RunError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .map_err(|err| RunError(format!("time before epoch: {err}")))
}

/// Send rejected run to quarantine. Reason is mandatory: rejection without it —
/// This is not a quarantine record, but its loss.
async fn quarantine(
    store: &impl EventStore,
    attempt: &CallAttempt,
    applied_risk: ToolRisk,
    reason: &str,
) -> Result<(), RunError> {
    if reason.trim().is_empty() {
        return Err(RunError(format!(
            "quarantine without a reason: the refusal for `{}`/`{}` is not recorded",
            attempt.call.tool, attempt.call.module
        )));
    }
    let recorded_at_secs = current_epoch_secs()?;
    let expires_at_secs = recorded_at_secs
        .checked_add(QUARANTINE_RETENTION_SECS)
        .ok_or_else(|| {
            RunError(format!(
                "quarantine retention deadline overflowed: {recorded_at_secs}"
            ))
        })?;
    let mut payload: BTreeMap<String, String> = BTreeMap::new();
    payload.insert("task_id".to_owned(), attempt.task_id.clone());
    payload.insert("tool".to_owned(), attempt.call.tool.clone());
    payload.insert("module".to_owned(), attempt.call.module.clone());
    payload.insert("reason".to_owned(), reason.to_owned());
    payload.insert("recorded_at_secs".to_owned(), recorded_at_secs.to_string());
    payload.insert("expires_at_secs".to_owned(), expires_at_secs.to_string());
    let seq = store
        .list_by_task(&attempt.task_id)
        .await
        .map_err(|err| RunError(format!("quarantine not read: {err}")))?
        .iter()
        .filter(|event| event.event_type == QUARANTINE_EVENT)
        .count() as u64;
    let event = Event {
        id: crate::events::event_id(&attempt.task_id, seq, QUARANTINE_EVENT),
        source: stellwerk_core::contract::EventSource::System,
        event_type: QUARANTINE_EVENT.to_owned(),
        actor: "policy".to_owned(),
        workspace: Some(attempt.workspace_ref.clone()),
        risk: column_risk(applied_risk),
        payload,
        ts: now_rfc3339(),
    };
    store
        .append(event)
        .await
        .map_err(|err| RunError(format!("quarantine not written: {err}")))
}

/// Read quarantine tasks for the current moment. Thin wrapper over
/// `quarantine_entries_at`, to avoid the caller from passing the clock by hand.
pub async fn quarantine_entries(
    store: &impl EventStore,
    task_id: &str,
) -> Result<Vec<QuarantineRecord>, RunError> {
    let now_secs = current_epoch_secs()?;
    quarantine_entries_at(store, task_id, now_secs).await
}

/// Read the quarantine task on the OBLIVIOUS moment `now_secs`. Expiration of the period - derivative
/// reading state: writing remains permanently in the append-only trail, and `now_secs`
/// allows checking the boundary without sleep and without system clock substitution.
///
/// Record without reason, caller identity, or time facts — reading error, not
/// pass and not omission: discarded record is indistinguishable from non-existent.
pub async fn quarantine_entries_at(
    store: &impl EventStore,
    task_id: &str,
    now_secs: u64,
) -> Result<Vec<QuarantineRecord>, RunError> {
    let events = store
        .list_by_task(task_id)
        .await
        .map_err(|err| RunError(format!("quarantine not read: {err}")))?;
    events
        .into_iter()
        .filter(|event| event.event_type == QUARANTINE_EVENT)
        .map(|event| {
            let field = |name: &str| {
                event
                    .payload
                    .get(name)
                    .filter(|value| !value.trim().is_empty())
                    .cloned()
                    .ok_or_else(|| {
                        RunError(format!("quarantine entry `{}` has no `{name}`", event.id))
                    })
            };
            let number = |name: &str| {
                let raw = field(name)?;
                raw.parse::<u64>().map_err(|_| {
                    RunError(format!(
                        "quarantine entry `{}` has a non-numeric `{name}`: {raw:?}",
                        event.id
                    ))
                })
            };
            let recorded_at_secs = number("recorded_at_secs")?;
            let expires_at_secs = number("expires_at_secs")?;
            if expires_at_secs < recorded_at_secs {
                return Err(RunError(format!(
                    "quarantine entry `{}` expires before it was written: {expires_at_secs} < {recorded_at_secs}",
                    event.id
                )));
            }
            let state = if now_secs > expires_at_secs {
                QuarantineState::Expired
            } else {
                QuarantineState::Active
            };
            Ok(QuarantineRecord {
                task_id: field("task_id")?,
                tool: field("tool")?,
                module: field("module")?,
                reason: field("reason")?,
                recorded_at_secs,
                expires_at_secs,
                state,
            })
        })
        .collect()
}

/// Risk of event in column `Event.risk`. There was once `R1` for
/// `ToolRisk::Unclassified` — that is, 'no one responded' became 'high risk',
/// and this value was nothing different from deliberately assigned R1. Now unknown
/// is called its state (`Unclassified`) and is serialized in `"unclassified"`.
fn column_risk(risk: ToolRisk) -> EventRisk {
    match risk {
        ToolRisk::Classified(class) => EventRisk::Classified(class),
        ToolRisk::Unclassified => EventRisk::Unclassified,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use stellwerk_core::contract::RetentionClass;
    use stellwerk_store::sqlite::SqliteStore;

    use super::*;

    fn attempt() -> CallAttempt {
        CallAttempt {
            task_id: "task-record".to_owned(),
            call: Call {
                tool: "read".to_owned(),
                module: "fs".to_owned(),
                risk: ToolRisk::Classified(stellwerk_core::contract::RiskClass::R0),
                data: DataClass::Public,
                model: ModelBinding {
                    id: "m-record".to_owned(),
                    provider: "local".to_owned(),
                    model_id: "fixture".to_owned(),
                    data_class: DataClass::Public,
                    retention: RetentionClass::FirstParty,
                    context_window: 1000,
                    max_output: 1000,
                    budget_tokens_per_task: 1000,
                },
                interactive: false,
            },
            caller: PolicyLevel::L0Local,
            workspace_ref: "ws-record".to_owned(),
        }
    }

    #[tokio::test]
    async fn record_refuses_a_verdict_without_policy_identity() {
        let store = SqliteStore::open(Path::new(":memory:")).expect("store");
        let err = record(
            &store,
            &attempt(),
            ToolRisk::Classified(stellwerk_core::contract::RiskClass::R0),
            None,
            RecordOutcome {
                status: CallStatus::Succeeded,
                reason: None,
                output_sha256: None,
            },
            None,
        )
        .await
        .expect_err("verdict without rule_id must not be written");
        assert!(err.0.contains("rule_id"), "err={}", err.0);
        assert!(
            store
                .list_by_task("task-record")
                .await
                .expect("read")
                .is_empty(),
            "nothing may be written when identity is absent"
        );
    }
}
