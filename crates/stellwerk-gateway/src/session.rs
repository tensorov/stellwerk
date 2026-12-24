//! Session: a point where permission, gate, shaping and receipt meet in one run.
//!
//! Gateway tools do not perform: `handle` asks for a weld `ToolBackend`. Linear run
//! (installation, solution, call, truncation, check) — M3/packet-12a; question and failure — 12b, truncation by
//! calibration `Session.token_calibration` — 12d: without a suitable measurement layer refuses, but
//! does not cut by the made-up price of a byte (F-24).
//!
//! Weld `ToolBackend` and survey `drive` intentionally declared here: the crate has none `tokio`, and
//! `Cargo.toml` outside `files_allowed`,

use std::fs;
use std::future::{ready, Future};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use stellwerk_core::contract::{PolicyLevel, RiskClass};

/// Exports, NOT second announcements: the second would have risk during mounting and risk in
/// `decide` different types, and translation between them sooner or later would bring `unwrap_or(R0)`.
pub use crate::gate::{CallRequest, Verdict};
pub use crate::mount::MountPlan;
pub use crate::permission::ToolRisk;
pub use crate::receipt::Receipt;
pub use crate::shaping::Shaped;

use crate::gate::decide;
use crate::shaping::shape;

/// Measured price of output byte: data is not present at the layer, they come as a parameter from the loader,
/// which reads `modules.toml` outside. Hardcoded here would be a second source of truth.
#[derive(Debug, Clone)]
pub struct TokenCalibration {
    /// Measurement provider: one `model_id` tokenization varies by provider,
    /// and thus costs vary.
    pub provider: String,
    /// Model to which the measurement relates: calibration of a foreign model will truncate according to the foreign one
    /// tokenizer, and distinguish this from its own non-existence.
    pub model_id: String,
    /// Tokens in a byte. Zero would mean 'nothing is worth outputting', and 'no one measured' —
    /// another state, so absence is expressed `None`, not `0.0` (Law 6).
    pub tokens_per_byte: f64,
    /// Measurement date, RFC 3339 UTC: the outdated calibration must be visible by date, not
    /// those who applied it.
    pub measured_at: String,
    /// Origin of the measurement: changes to the plan and removal from the live model age differently,
    /// a substitution of one by another is indistinguishable.
    pub source: String,
}

/// Session: mounted set, powers, and budget of one run.
#[derive(Debug, Clone)]
pub struct Session {
    /// Run identifier: it is also the question name in inbox and `run_id` in the check.
    pub id: String,
    /// What is mounted: tools outside the plan are not invoked.
    pub plan: MountPlan,
    /// Level of invoking powers — entry `decide`.
    pub caller: PolicyLevel,
    /// Context budget for run, in tokens.
    pub budget_tokens: u64,
    /// Calibration of this model: `None` -- no measurements, but not "free output". Truncation
    /// Output by budget reads this field (12c), not random bytes.
    pub token_calibration: Option<TokenCalibration>,
    /// Counter of successful calls: invisible call is not counted.
    pub calls: u64,
    /// Depth of subagents (V3). Field, not text instruction: when `risk >= R2` gate
    /// must keep it 0, and the rule without observable state through half a year not
    /// distinguish from absence of the rule.
    pub subagent_depth: u32,
    /// Root of the working place: from here is written `.stellwerk/inbox/<run_id>.json`. Without it
    /// question nowhere to lie, and 'recorded' not distinguish from 'not recorded'.
    pub root: PathBuf,
}

impl Session {
    /// Run one call: mounting → `decide` → call → receipt.
    ///
    /// Returns future, not `Result`: there is no executor in the crate, and `drive` below documents
    /// it itself. Question to operator and tool failure — M3/packet-12b, output truncation,
    /// to which calibration is needed `tokens_per_byte`, — 12c.
    pub fn handle<'a>(
        &'a mut self,
        req: &'a CallRequest,
        backend: &'a dyn ToolBackend,
    ) -> Pin<Box<dyn Future<Output = Result<CallOutcome, SessionError>> + Send + 'a>> {
        match self.refusal(req) {
            Ok(Some(verdict)) => {
                // Refusal - also a check: a call without trace is indistinguishable from non-existence (REVIEW §3.1).
                // He has no bodies, so the hash is of empty output, not 'not counted'.
                let receipt = self.receipt(req, &verdict, &sha256_hex(&[]), 0, false);
                return Box::pin(ready(Ok(CallOutcome {
                    verdict,
                    shaped: None,
                    receipt,
                })));
            }
            // Expired window — session failure, not refusal: the tool was not called, but the check is in the check
            // suspension would have recorded the decision, which was not taken (V4).
            Err(err) => return Box::pin(ready(Err(err))),
            Ok(None) => {}
        }
        // No refusal — remains the only remaining branch `decide`.
        let verdict = Verdict::Allow;
        // Arguments of `CallRequest` no, and the call input is an empty body: insert
        // to pass the garbage would be to pass the tool the wrong thing, which it would then say in the check.
        let input = String::new();
        let started = Instant::now();
        // `invoke` called here, not inside future: `Send`-future does not hold
        // `&dyn ToolBackend` without `Sync`, and side effects live in the future.
        let called = backend.invoke(&req.tool, &input);
        Box::pin(async move {
            let output = match called.await {
                Ok(output) => output,
                // Foreign tool failure. The order is mandatory: first, a receipt from what has already left,
                // then an error — when `Result<CallOutcome, _>` trail
                // disappears, while a call without a trail is indistinguishable from a call that never existed.
                // `Box<Receipt>` is mandatory: a receipt for 208 bytes against empty
                // `ApprovalTimeout` — this is an indirectness that rightly demands clippy.
                Err(source) => {
                    let duration_ms =
                        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                    let receipt = self.receipt(req, &verdict, &sha256_hex(&[]), duration_ms, false);
                    // `receipt` — `None` EXACTLY at `Unclassified`, and `decide` when
                    // `Unclassified` `Allow` does not issue (`gate.rs`:
                    // `Deny`without interaction — `Ask`, with interaction — `R0`
                    // ). Replace the check
                    let Some(receipt) = receipt else {
                        unreachable!("`decide` does not allow a call with an unknown risk");
                    };
                    // Counter does not grow: a completed call is one whose output has been received; fallen
                    // accounted for by check inside error, and second trace is not needed.
                    return Err(SessionError::Tool {
                        source,
                        receipt: Box::new(receipt),
                    });
                }
            };
            // Counter is after success: invisible call does not work.
            self.calls += 1;
            let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            // Truncation is resolved BEFORE check: check must say whether output is truncated, and guessing
            // this cannot be done by hash. `shaped` is always filled when a decision is made:
            // `None` after a real attempt to truncate would say 'truncation was not needed',
            // which is false, and the calling side would not distinguish it from a call, not yet shaped
            // that is not yet shaped.
            let shaped = match self.shaped(req, &output) {
                Ok(shaped) => shaped,
                Err(cause) => {
                    // The tool RESPONDED and the body is here: the check is inside the error, otherwise
                    // a call with no trace is indistinguishable from a call that did not exist (REVIEW §3.1).
                    // Truncation did not occur — this is indicated by the receipt, and the error names the cause.
                    let hash = sha256_hex(output.as_bytes());
                    let Some(receipt) = self.receipt(req, &verdict, &hash, duration_ms, false)
                    else {
                        unreachable!("`decide` does not allow a call with an unknown risk");
                    };
                    return Err(SessionError::Calibration {
                        cause,
                        receipt: Box::new(receipt),
                    });
                }
            };
            // We take the hash of the full body FROM `Shaped`, not by counting twice: it was calculated on
            // the body BEFORE truncation, and the artifact is named by it. The second count would have given two hashes,
            // and the artifact verification with the receipt would have passed on any output (REVIEW §3.3).
            let receipt =
                self.receipt(req, &verdict, &shaped.sha256, duration_ms, shaped.truncated);
            Ok(CallOutcome {
                verdict,
                shaped: Some(shaped),
                receipt,
            })
        })
    }

    /// The solution stopping the call: montage, then `decide`. `None` — call
    /// allowed and goes to the tool. `Err` — answer window on the already set question
    /// expired, and this is a session failure, not a refusal (V4).
    fn refusal(&self, req: &CallRequest) -> Result<Option<Verdict>, SessionError> {
        // Mounting DO `decide`: «is the tool mounted» has no risk relationship, and
        // question about an instrument that does not exist, to whom to ask.
        if let Some(reason) = mount_refusal(&self.plan, &req.tool) {
            return Ok(Some(Verdict::Deny { reason }));
        }
        let verdict = decide(req);
        match verdict {
            // Solution - only `decide`, there is no risk table for the session. `R5` excludes
            // itself (`Permission::Deny` to `Ask`-branches `RISK_PERMISSION`: second section
            // there would be a copy of the table for risk, and a wider section R5 would eliminate it `Ask` at R3/R4.
            Verdict::Deny { .. } => Ok(Some(verdict)),
            // A question without confirmation is not resolution (REVIEW §4.4), but `Suspended` obligated
            // differ from `Deny` (V4): go out to `suspend` along with inbox and response window.
            Verdict::Ask | Verdict::Suspended => self.suspend(req),
            Verdict::Allow => Ok(None),
        }
    }

    /// Operator question: `Suspended` and question on disk, or `Err`, if the response window has
    /// already expired for the previously set question.
    ///
    /// `Ask` (interactive run) and `Suspended` (non-interactive) converge in one
    /// action: `handle` does not receive responses, but reads their body of the run (M2-10).
    /// The recovery cycle here would be the second source of truth about the run.
    ///
    /// Depth of subagents on this path remains 0: at R2+ subagent is not created, but
    /// `subagent_depth` — observed state of this rule (V3). Textual prohibition
    /// model ignores, and the rule without a field through half a year cannot be distinguished from its absence.
    fn suspend(&self, req: &CallRequest) -> Result<Option<Verdict>, SessionError> {
        let dir = self.root.join(".stellwerk/inbox");
        let path = dir.join(format!("{}.json", self.id));
        // Already posed question - source of truth about the window: the period cannot be derived from 'now',
        // otherwise the expired question would again look fresh. The unread file by question is
        // not considered: it is indistinguishable from non-existence, and a new question about it is more honest.
        let pending = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<ApprovalRequest>(&raw).ok());
        match &pending {
            // No answer was given to the question, but no one refused: it is the expiration of the window, not
            // prohibition by policy, and the matter is different (V4, law 6).
            Some(asked) if expired(&asked.expires_at) => return Err(SessionError::ApprovalTimeout),
            // The question is still waiting for an answer: if not rewritten - `requested_at` he would have left under
            // a person who is looking at him, and the window would have extended itself by itself.
            Some(_) => return Ok(Some(Verdict::Suspended)),
            None => {}
        }
        // Rights on this path are absent in any outcome, but the question is obligated to LIE on the disk:
        // `Suspended` without a file is indistinguishable from 'the question is asked and lost', and the run has stopped
        // permanently without trace. Not registered — refusal with NAME as reason, not silence.
        let asked = self.approval_request(req);
        let wire = match serde_json::to_string(&asked) {
            Ok(wire) => wire,
            Err(err) => return Ok(Some(question_not_recorded(err))),
        };
        if let Err(err) = fs::create_dir_all(&dir).and_then(|()| fs::write(&path, wire)) {
            return Ok(Some(question_not_recorded(err)));
        }
        Ok(Some(Verdict::Suspended))
    }

    /// Operator question: who is asking, about which tool, and until when do they expect an answer.
    /// `empty_args_digest` — digest of EMPTY body: arguments of `CallRequest` no, and
    /// empty line would mean «not counted». The risk class is going its own way:
    /// `Unclassified` has to survive the circle through inbox, not degenerate into `R0`
    /// (`risk_wire`).
    fn approval_request(&self, req: &CallRequest) -> ApprovalRequest {
        let now = unix_secs();
        ApprovalRequest {
            run_id: self.id.clone(),
            tool: req.tool.clone(),
            risk: req.risk,
            empty_args_digest: sha256_hex(&[]),
            requested_at: rfc3339_utc(now),
            expires_at: rfc3339_utc(now.saturating_add(answer_window_secs(req.risk))),
        }
    }

    /// Call receipt. `None` — ONLY `Unclassified`: in `Receipt.risk` lies `RiskClass`,
    /// «unknown risk» does not fit there, but `R0` would mean zero risk (Law 6).
    /// Absence — a state, and its name is given by the reason in `Deny`, not silent `None`.
    /// `full_output_hash` — hash of the FULL body, `truncated` — what was done with it: without
    /// truncating the check would lie the same as with truncation, but silently.
    fn receipt(
        &self,
        req: &CallRequest,
        verdict: &Verdict,
        full_output_hash: &str,
        duration_ms: u64,
        truncated: bool,
    ) -> Option<Receipt> {
        let ToolRisk::Classified(risk) = req.risk else {
            return None;
        };
        Some(Receipt {
            call_id: call_id(&self.id, &req.tool),
            tool: req.tool.clone(),
            module: req.module.clone(),
            verdict: verdict.clone(),
            risk,
            empty_input_digest: sha256_hex(&[]),
            full_output_hash: full_output_hash.to_owned(),
            truncated,
            duration_ms,
            ts: rfc3339_utc(unix_secs()),
        })
    }

    /// Truncate the output based on the calibration of YOUR model, otherwise refusal with the NAME reason.
    ///
    /// Artifact catalog — next to inbox, the same `.stellwerk`: for the output that went
    /// to the file, there should be a place that the session knows about, not guessed by the caller.
    fn shaped(&self, req: &CallRequest, output: &str) -> Result<Shaped, String> {
        let tokens_per_byte = self.tokens_per_byte(req)?;
        let dir = self.root.join(".stellwerk/artifacts");
        // Error `shape` — not «inappropriate calibration» and not «instrument fell»: the body has
        // already been received, and dissolving it in `shaped: None` would mean «truncation not
        // was needed». The cause is the same error variant, with its name.
        shape(output, tokens_per_byte, &dir).map_err(|err| format!("shape: {err}"))
    }

    /// Appropriate value `tokens_per_byte` For this call's model — either refusal.
    ///
    /// Order is mandatory: first 'no one measured', then an inappropriate number, then
    /// foreign measurement. An inappropriate magnitude does not become 'output fits' — this would be
    /// the same solution adopted by default, but without any participation (Law 6).
    fn tokens_per_byte(&self, req: &CallRequest) -> Result<f64, String> {
        // `None` — 'no measurement', not zero: counting output as zero would mean declaring
        // it free, and there would be nothing to cut off then.
        let Some(calibration) = &self.token_calibration else {
            return Err("tokens_per_byte: no measurement; the output byte price is unknown".into());
        };
        let value = calibration.tokens_per_byte;
        // `is_finite` COMPARISONS: `NaN <= 0.0` false, and guards `> 0.0` would have passed
        // an inappropriate value, which in `shape` would look like "output fits".
        if !value.is_finite() || value <= 0.0 {
            return Err(format!(
                "tokens_per_byte: {value:?} is invalid; it must be finite and positive"
            ));
        }
        // Measurement of another pair "provider/model" cuts with a foreign tokenizer, and distinguish
        // such result from its own by appearance is impossible.
        if calibration.provider != req.model.provider || calibration.model_id != req.model.model_id
        {
            return Err(format!(
                "tokens_per_byte: the measurement is {}/{}, but the call goes to {}/{}",
                calibration.provider, calibration.model_id, req.model.provider, req.model.model_id
            ));
        }
        Ok(value)
    }
}

/// Question that could not be recorded: refusal with named reason. `Suspended` without
/// Disk question — this is 'asked and lost', and the run will not be aware of this.
fn question_not_recorded(cause: impl std::fmt::Display) -> Verdict {
    Verdict::Deny {
        reason: format!("question_not_recorded: {cause}"),
    }
}

/// Answer window in seconds: days, for R4 — four hours (the window is declared in `gate::decide`).
/// R4 — external observable effect: a decision made for the next days is already
/// belonging to another action. `Unclassified` — days, as for any class, except R4.
fn answer_window_secs(risk: ToolRisk) -> i64 {
    match risk {
        ToolRisk::Classified(RiskClass::R4) => 4 * 3_600,
        ToolRisk::Classified(_) | ToolRisk::Unclassified => 24 * 3_600,
    }
}

/// Has the answer window expired. `None` from the breakdown — it's not our mark, and the expiration is not
/// observed: calling it a timeout would imply a cause that did not exist.
/// The rights of such a path do not grant — the question is rewritten, the tool is not called.
fn expired(expires_at: &str) -> bool {
    match unix_secs_from_rfc3339(expires_at) {
        Some(deadline) => deadline <= unix_secs(),
        None => false,
    }
}

/// Refusal due to installation, until `decide`. Reason distinguishes 'filtered by assembly' and 'tool'
/// no": second should not be read as "policy prohibited".
fn mount_refusal(plan: &MountPlan, tool: &str) -> Option<String> {
    if plan.mounted.iter().any(|name| name == tool) {
        return None;
    }
    let why = match plan.skipped.iter().find(|(name, _)| name == tool) {
        Some((_, reason)) => format!(" — filtered out by mounting: {reason:?}"),
        None => String::new(),
    };
    Some(format!("not_mounted: tool {tool} is not mounted{why}"))
}

/// SHA-256 in hex: hashed and empty body, because "output was not" and "hash no
/// "counted" — different things, and they would have merged into an empty line.
fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Call identifier: `Event.id` is unique in the flow, and `append` sends `Conflict` on
/// repeats, therefore two identical refusals in one run should not divide `id`. Counter
/// there is no counter of refusals for the session — `calls` only increases on successful calls.
fn call_id(run: &str, tool: &str) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();
    format!("{run}-{nanos}-{tool}")
}

/// Unix seconds for `Receipt.ts`. `unwrap_or_default`, not panic: hours before epoch —
/// machine defect, and this is visible as 1970 year, not as «time unknown».
fn unix_secs() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

/// Check time in RFC 3339 UTC: `Event` compares times as strings, and empty or
/// faked time is indistinguishable from call time. Formatter is, because
/// `Cargo.toml` outside `files_allowed`, and the crate with the date to the gate is not connected.
fn rfc3339_utc(secs: i64) -> String {
    let (days, rest) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (rest / 3_600, (rest % 3_600) / 60, rest % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Year, month, and day by day from the epoch: carries and centuries are counted, not taken from the table,
/// which is obligated to check with the eye.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Unix seconds from the time mark in format `rfc3339_utc` (`YYYY-MM-DDTHH:MM:SSZ`).
/// `None` — the line is not in the format that this same session prints: guessing the meaning
/// of another time mark would be to decide the run's fate by the record, which no one wrote.
fn unix_secs_from_rfc3339(stamp: &str) -> Option<i64> {
    let body = stamp.strip_suffix('Z')?;
    let bytes = body.as_bytes();
    // Exactly the format that prints `rfc3339_utc`: 19 characters and separators on their
    // places. `2026-9-29T…` and `…+02:00` — other times, and taking them as ours would
    // compare the time with guess.
    if bytes.len() != 19 || bytes[10] != b'T' {
        return None;
    }
    for (at, want) in [(4, b'-'), (7, b'-'), (13, b':'), (16, b':')] {
        if bytes[at] != want {
            return None;
        }
    }
    let field = |range: std::ops::Range<usize>| body.get(range)?.parse::<i64>().ok();
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        field(0..4),
        field(5..7),
        field(8..10),
        field(11..13),
        field(14..16),
        field(17..19),
    ) else {
        return None;
    };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Days from the epoch by calendar date — inverse to `civil_from_days`, not a table: pair
/// «days ↔ date» must be mutually inverse, otherwise the response window scrolls, and the question with
/// expired term looks fresh.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let day_of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Call result, reaching the calling side.
#[derive(Debug)]
pub struct CallOutcome {
    /// Solution. `Deny` and `Suspended` — successful pass, not a session failure.
    pub verdict: Verdict,
    /// Truncation output by calibration. Filled ALWAYS when the call succeeded with
    /// a suitable calibration, and not filled where the tool was not called: `None`
    /// after the truncation attempt said 'truncation was not needed', which no one knows.
    pub shaped: Option<Shaped>,
    /// Call receipt. `Deny` — also a check: 'quiet' attempt is not visible in the investigation, and the call
    /// leaves no trace indistinguishable from non-existence. `None` — the risk of the call is unknown, and the class in check
    /// does not fit; the name gives a reason for refusal.
    pub receipt: Option<Receipt>,
}

/// Operator question: it is in the inbox and is read back by a person or the next one
/// It is a run, so we serialize.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// The run that asked the question: it is also the filename in the inbox.
    pub run_id: String,
    /// The tool being asked about: a person reads it, not the hash.
    pub tool: String,
    /// Risk of the tool. `Unclassified` — state, not zero risk.
    #[serde(with = "risk_wire")]
    pub risk: ToolRisk,
    /// Digest of EMPTY body arguments: arguments are `CallRequest` no, and confirm
    /// it is exactly what went away — the empty body. «Arguments are none» here
    /// indistinguishable from «arguments were empty», and empty they are recorded.
    pub empty_args_digest: String,
    /// When asked, RFC 3339 UTC.
    pub requested_at: String,
    /// Until what is expected to respond, RFC 3339 UTC. Expiration — `ApprovalTimeout`, not `Deny`.
    pub expires_at: String,
}

/// Conductor for `ToolRisk`: the class is serialized with its own impl of the contract (`"R1"`), and
/// `Unclassified` — as a separate word. Enumerations of risk here are not: it would be
/// second source of truth about classes already described in the contract.
mod risk_wire {
    use super::ToolRisk;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use stellwerk_core::contract::RiskClass;

    /// Word of UNKNOWN risk on the conductor: no `"R0"`, because the absence of data
    /// is obliged to survive the circle, not become a zero risk.
    const UNCLASSIFIED: &str = "unclassified";

    pub fn serialize<S: Serializer>(risk: &ToolRisk, out: S) -> Result<S::Ok, S::Error> {
        match risk {
            ToolRisk::Classified(class) => class.serialize(out),
            ToolRisk::Unclassified => out.serialize_str(UNCLASSIFIED),
        }
    }

    /// Unread line - parsing error, and NOT `R0`: class guessing is not allowed.
    pub fn deserialize<'de, D: Deserializer<'de>>(inbox: D) -> Result<ToolRisk, D::Error> {
        let raw = String::deserialize(inbox)?;
        if raw == UNCLASSIFIED {
            return Ok(ToolRisk::Unclassified);
        }
        // `Value`, not `from_str`: line on the wire has already been parsed, and `R2` without quotes
        // The JSON is invalid.
        serde_json::from_value::<RiskClass>(serde_json::Value::String(raw))
            .map(ToolRisk::Classified)
            .map_err(serde::de::Error::custom)
    }
}

/// The tool call interface is one method. A live process in the test is not needed: gateway
/// The tools do not execute, but the fake is substituted in place of them.
pub trait ToolBackend {
    /// Call the tool and pass its output. `Err` — The tool failed: foreign crash
    /// client, not policy denial.
    fn invoke(
        &self,
        tool: &str,
        input: &str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ToolError>> + Send + '_>>;
}

/// Tool failure. Newtype over foreign text, not a list of reasons: inventory of that,
/// As a foreign client falls, it would become a second source of truth about itself.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct ToolError(pub String);

/// Session refusal. The reason must be specified, and different refusals must be different
/// options: 'prohibited by policy' and 'no one responded' cannot be merged (V4).
#[derive(Debug, Error)]
pub enum SessionError {
    /// The tool fell, and the check is going inside the error: when `Result<CallOutcome, _>` he otherwise
    /// disappears, while a call without a trail is indistinguishable from a call that never existed.
    #[error("tool: {source}")]
    Tool {
        /// Foreign text of a failure - literally, without analyzing the causes.
        source: ToolError,
        /// Receipt for a completed call: failure - also a fact. In the box - a receipt for 208 bytes against
        /// empty `ApprovalTimeout`,
        receipt: Box<Receipt>,
    },
    /// and clippy rightly demands indirecting. `Deny`The response window has expired. A separate variant, but NOT
    /// No one refused, and this is different in the investigation.
    #[error("approval_timeout: the answer window has expired")]
    ApprovalTimeout,
    /// No means to measure: calibrations are missing, its value is inappropriate or removed from another model.
    /// Third outcome, not `Tool` ('instrument responded') and not `ApprovalTimeout` ('window'
    /// "The answer has nothing to do with this"), and silent refusal is indistinguishable from success (V4, law 6).
    #[error("calibration: {cause}")]
    Calibration {
        /// What exactly is with the measurement: it is not there, the value is inappropriate or of foreign model.
        cause: String,
        /// Check of the successful call: the body is received, it is not truncated. In the box — receipt on
        /// 208 bytes, and without indirect clippy rightly demands it to be packed.
        receipt: Box<Receipt>,
    },
}

/// Prove future to `Ready` without a foreign executor: crate from `tokio` does not depend, but
/// `Cargo.toml` outside `files_allowed`. One survey on 11a, 11b and 11c, not one in each.
///
/// `Pending` does not spin in vain: the flow-executor sleeps in `park`, and `wake` awakens
/// exactly through `unpark`. Token `unpark` stored until next `park`, therefore
/// therefore
/// the awakening coming between poll and sleep is not lost; false awakening `park` is safe - the cycle polls future again, not counts return
pub fn drive<F: Future>(future: F) -> F::Output {
    /// progress. `unpark` puts a token that
    /// will survive `park`, `wake` if it comes earlier.
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::park(),
        }
    }
}

/// Arithmetic date tests live in the file: functions are private, and extend them to `pub` radio
/// test — means changing the API of the crate. `SystemTime` does not substitute: pure here only
/// `unix_secs`, and the other three functions are pure and deterministic, so they are checked
/// explicitly by input, not by machine time.
#[cfg(test)]
mod tests {
    use super::{
        answer_window_secs, civil_from_days, days_from_civil, expired, rfc3339_utc,
        unix_secs_from_rfc3339,
    };
    use crate::permission::ToolRisk;
    use stellwerk_core::contract::RiskClass;

    /// Boundaries where the Hinnant arithmetic breaks: era, century shifts 1700,
    /// 1800, 1900, 2100 and 2200 (none are leap years), centuries divisible by 400 (1600, 2000,
    /// 2400 — leap year), boundaries of the 400-year era, days before the era and monthly transitions.
    /// Pairs "day ↔ date" are taken from the calendar, not derived from the checked function:
    /// Mutually erroneous pair would pass the test silently.
    const DAYS: &[(i64, i64, i64, i64)] = &[
        // epoch and its neighbors
        (0, 1970, 1, 1),
        (1, 1970, 1, 2),
        (-1, 1969, 12, 31),
        // days before the epoch: 31-day month, start of the year, leap 1968
        (-31, 1969, 12, 1),
        (-62, 1969, 10, 31),
        (-64, 1969, 10, 29),
        (-365, 1969, 1, 1),
        (-731, 1968, 1, 1),
        // non-leap centuries: after 28 February immediately follows 1 March
        (-98_557, 1700, 2, 28),
        (-98_556, 1700, 3, 1),
        (-62_033, 1800, 2, 28),
        (-62_032, 1800, 3, 1),
        (-25_510, 1900, 2, 27),
        (-25_509, 1900, 2, 28),
        (-25_508, 1900, 3, 1),
        (47_540, 2100, 2, 28),
        (47_541, 2100, 3, 1),
        (84_064, 2200, 2, 28),
        (84_065, 2200, 3, 1),
        // 400-year multiples: February 29th exists, and the era is exactly 146,097 days
        (-281_237, 1200, 1, 1),
        (-135_140, 1600, 1, 1),
        (-135_081, 1600, 2, 29),
        (10_957, 2000, 1, 1),
        (11_016, 2000, 2, 29),
        (19_782, 2024, 2, 29),
        (157_054, 2400, 1, 1),
        // Monthly transitions: 28/29/30/31st day and end of the year
        (30, 1970, 1, 31),
        (58, 1970, 2, 28),
        (59, 1970, 3, 1),
        (119, 1970, 4, 30),
        (424, 1971, 3, 1),
        (789, 1972, 2, 29),
        (729, 1971, 12, 31),
        (730, 1972, 1, 1),
        (10_956, 1999, 12, 31),
        (47_846, 2100, 12, 31),
    ];

    /// Moments of the day: midnight, last second, middle, and two non-round. One
    /// Time is scarce - `rest / 3_600`, `(rest % 3_600) / 60` and `rest % 60` They do not diverge -
    /// On each value `rest`.
    const CLOCKS: &[(i64, i64, i64)] = &[(0, 0, 0), (23, 59, 59), (12, 34, 56), (1, 2, 3)];

    /// Receipt 1-5: each boundary is a known pair «day ↔ date» in both directions, and
    /// for each day `unix_secs → rfc3339_utc → unix_secs_from_rfc3339` Returns
    /// original value. The time of day travels through all boundaries, including days before the epoch.
    #[test]
    fn civil_boundaries_are_known_pairs_in_both_directions_and_survive_the_stamp_round_trip() {
        for &(days, year, month, day) in DAYS {
            let civil = (year, month, day);
            assert_eq!(
                civil_from_days(days),
                civil,
                "day {days} gave the wrong date"
            );
            assert_eq!(
                days_from_civil(year, month, day),
                days,
                "date {civil:?} gave the wrong day"
            );
            for &(hour, minute, second) in CLOCKS {
                let stamp =
                    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z");
                let secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
                assert_eq!(
                    rfc3339_utc(secs),
                    stamp,
                    "seconds {secs} were printed wrong"
                );
                assert_eq!(
                    unix_secs_from_rfc3339(&stamp),
                    Some(secs),
                    "stamp {stamp} did not parse to those seconds"
                );
            }
        }
    }

    /// The time mark is read by a person, and `Event` Compares times by lines, therefore
    /// The format is fixed by literals, not the same build as printing. Minus
    /// Separately: before the epoch `rem_euclid` Must give midnight of the same day.
    #[test]
    fn the_stamp_is_the_wire_format_this_session_promises() {
        for (secs, stamp) in [
            (0, "1970-01-01T00:00:00Z"),
            (-1, "1969-12-31T23:59:59Z"),
            (-86_400, "1969-12-31T00:00:00Z"),
            (86_399, "1970-01-01T23:59:59Z"),
            (86_400, "1970-01-02T00:00:00Z"),
            (1_234_567_890, "2009-02-13T23:31:30Z"),
            (-2_208_988_800, "1900-01-01T00:00:00Z"),
            (4_107_542_399, "2100-02-28T23:59:59Z"),
        ] {
            assert_eq!(rfc3339_utc(secs), stamp, "seconds {secs}");
            assert_eq!(unix_secs_from_rfc3339(stamp), Some(secs), "stamp {stamp}");
        }
    }

    /// A mark, which this session did not print, cannot be parsed: otherwise the response time
    /// would be compared with guess. Each line here is rejected FOR ANY REASON — not even
    /// length, not by delimiter, not by non-existent field, not by two at once.
    #[test]
    fn a_stamp_this_session_never_wrote_is_not_read_as_a_time() {
        for bad in [
            "",
            "1970-01-01T00:00:00",
            "1970-01-01 00:00:00Z",
            "1970-01-01T00:00:0Z",
            "1970-01/01T00:00:00Z",
            "1970-01-01T00-00:00Z",
            "1970-00-01T00:00:00Z",
            "1970-13-01T00:00:00Z",
            "1970-01-00T00:00:00Z",
            "1970-01-32T00:00:00Z",
            "1970-01-01T24:00:00Z",
            "1970-01-01T00:60:00Z",
            "1970-01-01T00:00:60Z",
            "1970-13-32T00:00:00Z",
            "1970-01-01Taa:00:00Z",
            "197-01-01T00:00:00Z",
        ] {
            assert_eq!(
                unix_secs_from_rfc3339(bad),
                None,
                "{bad:?} was accepted as our time"
            );
        }
    }

    /// Response window is declared in `gate::decide`: R4 — four hours, all other classes and
    /// unknown risk — a day. "Unknown" here is not "zero", otherwise the period would have ended
    /// at the moment of raising the question (Law 6).
    #[test]
    fn the_answer_window_is_four_hours_for_r4_and_a_day_for_every_other_risk() {
        assert_eq!(
            answer_window_secs(ToolRisk::Classified(RiskClass::R4)),
            4 * 3_600
        );
        for risk in [
            ToolRisk::Classified(RiskClass::R0),
            ToolRisk::Classified(RiskClass::R1),
            ToolRisk::Classified(RiskClass::R2),
            ToolRisk::Classified(RiskClass::R3),
            ToolRisk::Classified(RiskClass::R5),
            ToolRisk::Unclassified,
        ] {
            assert_eq!(answer_window_secs(risk), 24 * 3_600, "window for {risk:?}");
        }
    }

    /// The date of the broken case determines the fate of the question exactly here, so it is checked together with
    /// hours: the past deadline has expired, the future one has not, and the foreign line's expiration is not
    /// attached (the unknown does not become either a refusal or a timeout, law 6).
    #[test]
    fn only_a_reached_deadline_read_from_our_own_format_is_expired() {
        assert!(
            expired("1970-01-01T00:00:00Z"),
            "a past deadline did not expire"
        );
        assert!(
            !expired("2999-12-31T23:59:59Z"),
            "a future deadline expired"
        );
        assert!(
            !expired("a deadline in a foreign format"),
            "a foreign string was given a timeout"
        );
    }
}
