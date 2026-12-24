//! Call receipt: written record of each tool call.
//!
//! Gateway tools do not execute — they decide what can be done and write what was done
//! Resolved. The record is made for EVERY call, including forbidden ones: prohibition - also
//! Fact, obligated to enter the flow, otherwise 'silent' attempts are not visible in
//! Investigation. A call without a check did not occur: no single trace in the flow
//! The call is indistinguishable from non-existence.
//!
//! Bodies never go into the check: secret from arguments does not leave into the flow (REVIEW §3.2).
//! Exits sha256 of full body OUTPUT, and by input - only canonical digest
//! empty body, because the body of input has no layer: `CallRequest` arguments do not carry.
//! `""` Instead of digest would mean 'did not count', but this is another state.

use std::collections::BTreeMap;

use stellwerk_core::contract::{Event, EventRisk, EventSource, RiskClass};

/// Decision on call. Reexport from `gate`, and not the second declaration: verdict in check
/// and verdict `decide` must be of the same type, otherwise check could have been pro
/// call which was not there. `Suspended` separated from `Deny` (V4): "no one"]
/// The responses "answered" and "prohibited by policy" are distinguishable both in the check and in the flow.
pub use crate::gate::Verdict;

/// Call receipt: everything known about the call after the decision.
#[derive(Debug, Clone)]
pub struct Receipt {
    /// Call identifier: by which the receipt is found in the flow.
    pub call_id: String,
    /// Tool name.
    pub tool: String,
    /// MCP module from which the tool; it is also `actor` events.
    pub module: String,
    /// Decision on the call. `Deny` — also a check, not the absence of a check.
    pub verdict: Verdict,
    /// Call risk class: the same goes into the flow as in the solution.
    pub risk: RiskClass,
    /// Digest of EMPTY body: the body of the input has no elements — `CallRequest` it does not carry arguments,
    /// and only the hash goes into the flow. 'No input' here is indistinguishable from 'input was empty', and
    /// it is recorded as empty.
    pub empty_input_digest: String,
    /// SHA-256 of the full output body, calculated before shaping and not saved: verify
    /// It can only be verified at the time of capture. On failure and rejection paths, there is no body, and here lies
    /// digest of an empty body.
    pub full_output_hash: String,
    /// The output is truncated, the full body went into the artifact.
    pub truncated: bool,
    /// Duration of the call in milliseconds. `u64`, not `f64`: time is not fractional.
    pub duration_ms: u64,
    /// Call time in RFC 3339 (UTC) — format expected `Event`.
    pub ts: String,
}

impl Receipt {
    /// Convert check into flow event: `gateway.call` for task `task_id`.
    ///
    /// Unique path of call in flow. `task_id` It is mandatory precisely because,
    /// that `append` puts `payload["task_id"]` in a separate column, and
    /// `list_by_task` selects based on it (stellwerk-store, `sqlite.rs`): check without
    /// `task_id` would not be found, and a call without trace is indistinguishable from non-existence.
    /// `workspace` is filled: federal (`None`) check call never exists.
    /// It comes as an argument, not a module constant: substitution of the constant was
    /// the only exit, until the value was indeterminate, but check with foreign
    /// constant appears complete, points to where the call was, and with one
    /// working place is indistinguishable from the actual value. An empty line
    /// is not expressed: it would mean "not counted," but a check without place is not counted.
    pub fn to_event(&self, task_id: &str, workspace: &str) -> Event {
        let mut payload = BTreeMap::new();
        payload.insert("task_id".to_owned(), task_id.to_owned());
        payload.insert("call_id".to_owned(), self.call_id.clone());
        payload.insert("tool".to_owned(), self.tool.clone());
        // `Debug` selected not for beauty, but because it has no loss: `Deny`
        // it carries the cause, and the cause must reach the flow. Lossless scheme,
        // otherwise the investigation will not distinguish 'prohibited by policy' from 'not asked',
        payload.insert("verdict".to_owned(), format!("{:?}", self.verdict));
        payload.insert("truncated".to_owned(), self.truncated.to_string());
        payload.insert(
            "empty_input_digest".to_owned(),
            self.empty_input_digest.clone(),
        );
        payload.insert("full_output_hash".to_owned(), self.full_output_hash.clone());
        payload.insert("duration_ms".to_owned(), self.duration_ms.to_string());

        Event {
            id: self.call_id.clone(),
            source: EventSource::System,
            event_type: "gateway.call".to_owned(),
            actor: self.module.clone(),
            workspace: Some(workspace.to_owned()),
            risk: EventRisk::Classified(self.risk),
            payload,
            ts: self.ts.clone(),
        }
    }
}
