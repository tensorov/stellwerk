//! # Run events log in the store
//!
//! Each step Pi must become a federation event: `RunOutcome` keeps only the final results
//! counters, while the journal — the only place where you can see WHAT the run did.
//!
//! Invariants of mapping: `payload["task_id"]` required — `append` exits it to
//! column and `list_by_task` selects by it; `id` is unique in run and sorted by
//! order of writing (selection is ordered by `(ts, id)`, and `ts` not more accurate than seconds);
//! The reason for the refusal verdict is in the payload (`loop`, `no_tool_steps`, `too_few_turns`),
//! Otherwise, refusals would have merged into one 'invalid' (Law 6). `workspace` —
//! `spec.workspace_ref`, `source` — `EventSource::System`.
//! GREEN M2/packet-12: The verdict comes ready — here it is only NAMED, the decision
//! is made `runner::verdict_for`, and the second opinion on the run's validity diverged
//! from the first in silence.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::runner::{RunOutcome, StopReason};
use stellwerk_core::contract::{Event, EventRisk, EventSource, RiskClass, TaskSpec};

/// `Verdict` declared in `runner` (M2-09) and here ONLY is re-exported: verdict on
/// run one, second `Verdict` would have diverged from the first in meaning.
pub use crate::runner::Verdict;

/// Step view. Risk is a property of STEP VIEW, not an arbitrary field of the event: otherwise step
/// networks could be written as `R1` and lose the exit outward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// File edit in the sandbox: R1, it reverts by deleting the sandbox.
    FileWrite,
    /// Network call outward: R2, only public-data goes outward.
    Network,
}

impl StepKind {
    /// The only place where a step becomes a risk: the mapper copies it, and
    /// does not resolve it again - otherwise, two solutions will diverge.
    pub fn risk(self) -> RiskClass {
        match self {
            StepKind::FileWrite => RiskClass::R1,
            StepKind::Network => RiskClass::R2,
        }
    }
}

/// One run step. The step numbers here are not present: the order defines the position in the slice, and the counter
/// Inside the step, it would diverge from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub kind: StepKind,
    /// The name of the called tool: in the payload of the step, otherwise the step is indistinguishable during parsing.
    pub tool: String,
}

/// Events of the run in the order of recording: `run.start`, by `run.step` on the step, then `run.end`
/// and, in case of an invalid verdict, `run.invalid` with the reason in the payload.
pub fn events_for(spec: &TaskSpec, outcome: &RunOutcome, steps: &[Step]) -> Vec<Event> {
    let mut journal = Journal::new(spec);
    journal.push("run.start", EventRisk::Classified(RiskClass::R1), &[]);
    for step in steps {
        let tool = step.tool.as_str();
        journal.push(
            "run.step",
            EventRisk::Classified(step.kind.risk()),
            &[("tool", tool)],
        );
    }
    // End of run is not quieter than the most risky step: the network was already exiting outward, and quiet
    // `run.end` would hide this from the risk sampling. There were no steps — only start, that is
    // R1: 'maximum on empty set' would be a fabricated exit outward.
    let peak = steps
        .iter()
        .map(|s| s.kind.risk())
        .max()
        .unwrap_or(RiskClass::R1);
    journal.push(
        "run.end",
        EventRisk::Classified(peak),
        &[
            ("stop_reason", stop_name(outcome.stop_reason)),
            ("verdict", verdict_name(outcome.verdict)),
            ("tool_steps", &outcome.tool_steps.to_string()),
            ("turns", &outcome.turns.to_string()),
            (
                "total_input_tokens",
                &outcome.total_input_tokens.to_string(),
            ),
        ],
    );
    // Refusal is written ONLY upon refusal: a record 'invalid' in a valid run would erase
    // the difference between 'checked and good' and 'not checked' (Law 6).
    if let Some(reason) = verdict_reason(outcome.verdict) {
        journal.push(
            "run.invalid",
            EventRisk::Classified(RiskClass::R1),
            &[
                ("reason", reason),
                ("verdict", verdict_name(outcome.verdict)),
            ],
        );
    }
    journal.events
}

/// Deterministic event id: pure function of run, number, and type.
/// The same input produces the same id in any process — process-level
/// A counter would make replay non-reproducible (B-04). The schema is fixed in
/// `docs/receipt-v1.md`; replay counts the expected id of this same function.
pub fn event_id(run_id: &str, seq: u64, kind: &str) -> String {
    match kind {
        crate::receipt::CALL_EVENT => format!("{run_id}-call-{seq:08}"),
        crate::receipt::CHAIN_EVENT => format!("{run_id}-chain"),
        crate::runner::POLICY_CHECKPOINT_EVENT => format!("{run_id}-policy-checkpoint"),
        "run.quarantine" => format!("{run_id}-quarantine-{seq:08}"),
        "run.start" | "run.step" | "run.end" | "run.invalid" => format!("{run_id}-{seq:08}"),
        other => format!("{run_id}-{seq:08}-{}", other.replace('.', "_")),
    }
}

/// Replay refusal. Difference in order and unknown type — DIFFERENT states: first
/// means «data diverged», second — «check without means» (Law 6).
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ReplayError {
    #[error("diverged at {index}: expected {expected}, actual {actual}")]
    Diverged {
        index: usize,
        expected: String,
        actual: String,
    },
    #[error("unknown evidence kind at {index}: {kind}")]
    Unknown { index: usize, kind: String },
}

/// Final replay: resorted events and independently recalculated counter and tail.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayReport {
    pub events: Vec<Event>,
    pub receipt_count: u64,
    pub chain_tail: String,
}

/// Play A-03 bundle, without touching the source. Events are rewritten in
/// resorted log, id are verified with [`event_id`], and the tail of the chain is
/// recalculated — manifest without recalculation is not believed. Any discrepancy — `Diverged`.
pub fn replay_bundle(bundle: &crate::receipt::ReceiptBundle) -> Result<ReplayReport, ReplayError> {
    let mut replayed = Vec::with_capacity(bundle.events.len());
    let mut call_seq = 0u64;
    let mut last_call_index = 0usize;
    for (index, event) in bundle.events.iter().enumerate() {
        let seq = match event.event_type.as_str() {
            crate::receipt::CALL_EVENT => {
                last_call_index = index;
                let seq = call_seq;
                call_seq += 1;
                seq
            }
            crate::receipt::CHAIN_EVENT => 0,
            crate::runner::POLICY_CHECKPOINT_EVENT => 0,
            other => {
                return Err(ReplayError::Unknown {
                    index,
                    kind: other.to_owned(),
                })
            }
        };
        let expected = event_id(&bundle.task_id, seq, &event.event_type);
        if expected != event.id {
            return Err(ReplayError::Diverged {
                index,
                expected,
                actual: event.id.clone(),
            });
        }
        replayed.push(event.clone());
    }

    let receipts = crate::receipt::chain(&replayed).map_err(|err| ReplayError::Diverged {
        index: last_call_index,
        expected: "valid receipt chain".to_owned(),
        actual: err.to_string(),
    })?;
    let receipt_count = receipts.len() as u64;
    let chain_tail = crate::receipt::chain_tail(&receipts);

    let anchors: Vec<&Event> = replayed
        .iter()
        .filter(|event| event.event_type == crate::receipt::CHAIN_EVENT)
        .collect();
    let anchor = match anchors.as_slice() {
        [anchor] => *anchor,
        _ => {
            return Err(ReplayError::Diverged {
                index: last_call_index,
                expected: "exactly one run.chain anchor".to_owned(),
                actual: format!("{} anchors", anchors.len()),
            })
        }
    };
    let anchor_count = anchor
        .payload
        .get("receipt_count")
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| ReplayError::Diverged {
            index: last_call_index,
            expected: "run.chain receipt_count".to_owned(),
            actual: anchor
                .payload
                .get("receipt_count")
                .cloned()
                .unwrap_or_else(|| "<missing>".to_owned()),
        })?;
    let anchor_tail = anchor
        .payload
        .get("chain_tail")
        .filter(|value| !value.is_empty())
        .cloned()
        .ok_or_else(|| ReplayError::Diverged {
            index: last_call_index,
            expected: "run.chain chain_tail".to_owned(),
            actual: "<missing>".to_owned(),
        })?;

    if anchor_count != receipt_count {
        return Err(ReplayError::Diverged {
            index: last_call_index,
            expected: anchor_count.to_string(),
            actual: receipt_count.to_string(),
        });
    }
    if anchor_tail != chain_tail {
        return Err(ReplayError::Diverged {
            index: last_call_index,
            expected: anchor_tail,
            actual: chain_tail.clone(),
        });
    }
    if let Some(manifest) = &bundle.manifest {
        if manifest.receipt_count != receipt_count {
            return Err(ReplayError::Diverged {
                index: last_call_index,
                expected: manifest.receipt_count.to_string(),
                actual: receipt_count.to_string(),
            });
        }
        if manifest.chain_tail != chain_tail {
            return Err(ReplayError::Diverged {
                index: last_call_index,
                expected: manifest.chain_tail.clone(),
                actual: chain_tail.clone(),
            });
        }
    }

    Ok(ReplayReport {
        events: replayed,
        receipt_count,
        chain_tail,
    })
}

/// Replay specification: specification, ONE timestamp for the entire run, event number and
/// accumulated events. The number increases automatically upon addition: a manual counter would diverge from
/// the order of recording, while the log only lies in one direction - smaller.
struct Journal<'a> {
    spec: &'a TaskSpec,
    ts: String,
    written: usize,
    events: Vec<Event>,
}

impl<'a> Journal<'a> {
    /// Time stamp is taken once per run: events differ by number, not
    /// time - otherwise adjacent events would be in different seconds, and the order
    /// of selection would depend on the machine's speed.
    fn new(spec: &'a TaskSpec) -> Self {
        Self {
            spec,
            ts: now_rfc3339(),
            written: 0,
            events: Vec::new(),
        }
    }

    /// Add event of run. `task_id` is placed in the payload ALWAYS: `append` excludes
    /// it into the column, and without it, the event will not be included in any selection by the task.
    ///
    /// Width of the number in `id` is fixed and has a buffer: `id` is compared lexicographically,
    /// and transition from `9999` on `10000` would reassign events of the end of the run.
    fn push(&mut self, event_type: &str, risk: EventRisk, extra: &[(&str, &str)]) {
        let mut payload: BTreeMap<String, String> = extra
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        payload.insert("task_id".to_owned(), self.spec.id.clone());
        let id = event_id(&self.spec.id, self.written as u64, event_type);
        self.written += 1;
        self.events.push(Event {
            id,
            source: EventSource::System,
            event_type: event_type.to_owned(),
            actor: self.spec.model_ref.clone(),
            workspace: Some(self.spec.workspace_ref.clone()),
            risk,
            payload,
            ts: self.ts.clone(),
        });
    }
}

/// Name of the refusal verdict. U `Valid` refusal OF NOT: `None`, not `Some("valid")` — otherwise good
/// run and refusal were one line in payload (law 6).
fn verdict_reason(verdict: Verdict) -> Option<&'static str> {
    match verdict {
        Verdict::Valid => None,
        Verdict::InvalidLoop => Some("loop"),
        Verdict::InvalidNoToolSteps => Some("no_tool_steps"),
        Verdict::InvalidTooFewTurns => Some("too_few_turns"),
    }
}

/// Name of the verdict for `run.end`. Refusals take the same names as `verdict_reason`: two
/// name tables would have diverged, and parsing a refusal would become a trap for the reader.
fn verdict_name(verdict: Verdict) -> &'static str {
    verdict_reason(verdict).unwrap_or("valid")
}

/// Name of the stop reason. `unreported` — our word about the provider's silence, not the name
/// from the Pi flow: name silence `stop` it would be to invent a provider solution and run
/// without reason would be indistinguishable from a run with a reason (Law 6).
fn stop_name(stop: StopReason) -> &'static str {
    match stop {
        StopReason::Stop => "stop",
        StopReason::Error => "error",
        StopReason::Timeout => "timeout",
        StopReason::Aborted => "aborted",
        StopReason::Unreported => "unreported",
    }
}

/// Timestamp in RFC 3339 UTC. There is no time crate in dependencies, and the contract keeps
/// `ts` line: one function formatting cheaper to write than to bring in a dependency
/// for one field. Clocks BEFORE 1970 - broken clocks, and `1970-01-01T00:00:00Z` here means
/// "time is unknown", not "launch moment": it is not possible to substitute `now" in this case
/// (Law 6).
///
/// `pub(crate)`, not `fn`: call receipt (`runner::record`, M4-06) also carries a tag
/// time, and the second such formatter in the same crate would have gone wrong with this
/// all borders - including the interpretation of hours BEFORE 1970.
pub(crate) fn now_rfc3339() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    rfc3339_from_secs(secs)
}

/// Time mark from SECONDS, not from machine hours: impure remains one, on
/// `SystemTime::now()`. Daily breakdown is checked on nights and on the boundary of days — there
/// `tod / 3600`, `(tod % 3600) / 60` and `tod % 60` diverge from each other, while in the middle
/// Every day, all three give the same result.
fn rfc3339_from_secs(secs: i64) -> String {
    let (year, month, day) = civil_from_days(secs.div_euclid(86_400));
    let tod = secs.rem_euclid(86_400);
    let (hour, min, sec) = (tod / 3600, (tod % 3600) / 60, tod % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Date from days from the epoch (Hinanta algorithm): shifting by 719468 converts the start of the year into
/// March as the start of the count 1 March 400 AD, and then year, month, and day are counted as integers.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097) as u64; // [0, 146096]
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153; // [0, 11], march = 0
    let day = (day_of_year - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Date and time tests live in the file: `civil_from_days` private, and expand it to `pub`
/// For the test — means changing the crate's API. `SystemTime` is not substituted: impure remained
/// only on `now_rfc3339`, and both checked functions are clean, so they run on explicit
/// inputs, not on the machine's hour.
#[cfg(test)]
mod tests {
    use super::{civil_from_days, rfc3339_from_secs, stop_name, verdict_name, Verdict};
    use crate::runner::StopReason;

    /// Boundaries where the Hinnant arithmetic breaks: era and its neighbors, days DO
    /// epochs, century shifts 1900 and 2100 (both non-leap years), boundaries of the 400-year era
    /// (each exactly 146097 days, start of the era - March 1), monthly transitions.
    /// Pairs «day ↔ date» are taken from the calendar, and NOT derived from `civil_from_days`:
    /// mutually erroneous pair would pass check in silence.
    const DAYS: &[(i64, i64, u32, u32)] = &[
        // epoch and its neighbors
        (0, 1970, 1, 1),
        (1, 1970, 1, 2),
        (-1, 1969, 12, 31),
        // Days before the epoch: 31-day month, start of year, leap 1968
        (-31, 1969, 12, 1),
        (-365, 1969, 1, 1),
        (-731, 1968, 1, 1),
        // year NOT leap: after 28 February immediately comes 1 March
        (-25_509, 1900, 2, 28),
        (-25_508, 1900, 3, 1),
        (47_540, 2100, 2, 28),
        (47_541, 2100, 3, 1),
        // boundaries of the 400-year era: 29 February exists, era — exactly 146097 days
        (-135_081, 1600, 2, 29),
        (-135_080, 1600, 3, 1),
        (11_016, 2000, 2, 29),
        (11_017, 2000, 3, 1),
        (157_113, 2400, 2, 29),
        (157_114, 2400, 3, 1),
        // Monthly transitions: 28/29/30/31st day and end of the year
        (30, 1970, 1, 31),
        (58, 1970, 2, 28),
        (59, 1970, 3, 1),
        (119, 1970, 4, 30),
        (729, 1971, 12, 31),
        (730, 1972, 1, 1),
        (789, 1972, 2, 29),
    ];

    /// Moments of the day: midnight (`tod = 0`), exactly one o'clock, noon, end of the day, exactly a day,
    /// two marks before the epoch and one non-circular. Exactly these values differentiate `tod / 3600`,
    /// `(tod % 3600) / 60` and `tod % 60` — in the middle of the day, all three give the same result, and
    /// test on «middle of the day» would not have killed any of the three. Expectations are literals.
    const STAMPS: &[(i64, &str)] = &[
        (0, "1970-01-01T00:00:00Z"),
        (3_600, "1970-01-01T01:00:00Z"),
        (43_200, "1970-01-01T12:00:00Z"),
        (86_399, "1970-01-01T23:59:59Z"),
        (86_400, "1970-01-02T00:00:00Z"),
        (-1, "1969-12-31T23:59:59Z"),
        (-86_400, "1969-12-31T00:00:00Z"),
        (1_234_567_890, "2009-02-13T23:31:30Z"),
    ];

    /// Reverse `civil_from_days` reassembly of day with another algorithm: ordinal number
    /// year, table of months and rule of leap years. General with the checked function
    /// only name on input. `div_euclid`, not `/`: for negative years integer
    /// division in Rust truncates to zero, and ordinal needs a full.
    fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
        const CUM: [i64; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        let leap_seen = |y: i64| y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400);
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let ordinal = 365 * (year - 1970) + leap_seen(year - 1) - leap_seen(1969);
        ordinal + CUM[month as usize - 1] + i64::from(day) - 1 + i64::from(leap && month > 2)
    }

    /// Acceptance 1 — known pairs: named boundaries give named date. Catches incorrect
    /// constant (`719_468`, `146_097`, `146_096`, `36_524`, `1460`, `153`, `5`, `400`).
    /// Oracle is anchored to the same table, so "incorrect date, incorrect day" will not pass.
    /// will not pass.
    #[test]
    fn every_named_boundary_is_a_known_day_and_date_pair() {
        for &(days, year, month, day) in DAYS {
            assert_eq!(
                civil_from_days(days),
                (year, month, day),
                "day {days} gave the wrong date"
            );
            assert_eq!(
                days_from_civil(year, month, day),
                days,
                "date {year}-{month}-{day} gave the wrong day"
            );
        }
    }

    /// Receipt 2 — round-trip: five er in both directions from the epoch, DAY AFTER DAY, ±730_485 =
    /// ±5 · 146_097. Catches swapped operands, which on twenty named days
    /// They could match. The Oracle is built with a different algorithm and repeats all pairs
    /// packet-21 from `session.rs` (35 pieces, zero discrepancies) — total with the checked one
    /// function only the formula of entry.
    #[test]
    fn five_eras_in_both_directions_come_back_to_the_same_day() {
        for days in -730_485..=730_485 {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(
                days_from_civil(year, month, day),
                days,
                "day {days} parsed to {year}-{month}-{day} and did not round-trip"
            );
        }
    }

    /// Receipt 3 — disassembly of days: `tod = 0`, exactly one hour, exactly one day and maximum day plus
    /// day before the epoch, where the minus sign is obligated to give midnight of THE SAME day. Markers —
    /// literals, not the same assembly as printing.
    #[test]
    fn the_clock_divisions_disagree_exactly_at_the_named_boundaries() {
        for &(secs, stamp) in STAMPS {
            assert_eq!(rfc3339_from_secs(secs), stamp, "seconds {secs}");
        }
    }

    /// The name of the refusal in the payload is the only thing that distinguishes a successful run from a refusal one
    /// (Law 6), therefore all names have been checked, including "valid": empty string instead of
    /// name is indistinguishable from "name not present".
    #[test]
    fn every_verdict_and_stop_reason_carries_its_own_name() {
        assert_eq!(
            [
                verdict_name(Verdict::Valid),
                verdict_name(Verdict::InvalidLoop),
                verdict_name(Verdict::InvalidNoToolSteps),
                verdict_name(Verdict::InvalidTooFewTurns)
            ],
            ["valid", "loop", "no_tool_steps", "too_few_turns"]
        );
        assert_eq!(
            [
                stop_name(StopReason::Stop),
                stop_name(StopReason::Error),
                stop_name(StopReason::Timeout),
                stop_name(StopReason::Aborted),
                stop_name(StopReason::Unreported)
            ],
            ["stop", "error", "timeout", "aborted", "unreported"]
        );
    }
}
