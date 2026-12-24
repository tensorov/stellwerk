//! Test cases for call receipts: record each call in the stream, the call without a receipt did not occur.
//! (M3-09 RED). RED: `to_event` — a dummy, six scenarios fall, run.
//! Compiles. The module takes the public API, not `#[path]`He compiled it.
//! He left the second copy unverified (F-14).

use sha2::{Digest, Sha256};
use stellwerk_core::contract::{Event, EventRisk, EventSource, RiskClass};
use stellwerk_gateway::receipt::{Receipt, Verdict};

/// The task is written in the stream of the process: `append` It puts `payload["task_id"]` into a separate column, and
/// selects by it. `list_by_task` The bodies of the calls: noticeably longer than the hash to prevent a body leak from confusing with the hash.
const TASK: &str = "task-m3-09";
/// The place of the call in the scenarios, which it doesn't matter to:
const INPUT: &str = r#"{"path":"crates/stellwerk-gateway/src/receipt.rs"}"#;
const OUTPUT: &str = "Surface of the receipt declared, body - M3-10";
/// It transmits explicitly:
/// the value that the calling side gives, and the substitution of its constant would remain.
/// The check is not visible, but there are more than one workstations.
const WORKSPACE: &str = "ws-stellwerk";

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The call check with a given verdict. The fields hash is calculated, not the module: verification.
/// It is pointless to compare an instrument with itself when the instrument and the compared one both have the same code.
fn receipt(verdict: Verdict) -> Receipt {
    Receipt {
        call_id: "call-1".into(),
        tool: "read_file".into(),
        module: "reg".into(),
        verdict,
        risk: RiskClass::R2,
        empty_input_digest: sha256_hex(INPUT.as_bytes()),
        full_output_hash: sha256_hex(OUTPUT.as_bytes()),
        truncated: false,
        duration_ms: 12,
        ts: "2026-09-28T10:00:00Z".into(),
    }
}

#[test]
fn every_call_becomes_a_gateway_call_event() {
    // Given: a call check R2 from the module reg. Then: the event of the stream is:
    // `gateway.call` from the System, the actor is the module, the risk is from the call check, the workspace is filled.
    let event = receipt(Verdict::Allow).to_event(TASK, WORKSPACE);
    assert_eq!(event.event_type, "gateway.call");
    assert_eq!(event.source, EventSource::System);
    assert_eq!(event.actor, "reg", "Actor - module, not agent");
    assert_eq!(
        event.risk,
        EventRisk::Classified(RiskClass::R2),
        "Risk is taken from the receipt"
    );
    assert!(event.workspace.is_some(), "Workspace must be filled");
}

#[test]
fn payload_carries_the_keys_that_make_a_call_findable() {
    // Given: a call check. Then: the payload carries five mandatory keys, and especially — without it. `task_id`
    // The call will not find, and the call will be failed when the call check is fully "successful". `list_by_task` The call will not find, and the call will be failed when the call check is fully "successful".
    // The call will not find, and the call will be failed when the call check is fully "successful".
    let event = receipt(Verdict::Allow).to_event(TASK, WORKSPACE);
    let payload = &event.payload;
    assert_eq!(payload.get("task_id").map(String::as_str), Some(TASK));
    assert_eq!(payload.get("call_id").map(String::as_str), Some("call-1"));
    assert_eq!(payload.get("tool").map(String::as_str), Some("read_file"));
    assert_eq!(payload.get("truncated").map(String::as_str), Some("false"));
    assert!(payload.contains_key("verdict"), "Verdict in payload");
}

#[test]
fn denied_call_is_recorded_too() {
    // Given: a forbidden call with a reason, plus permission and "no one replied".
    // Then: the denial also triggers an event, and it is distinguishable from the permission in the flow.
    // and from `Suspended` — Otherwise, the investigation won't distinguish between refusal and silence.
    let reason = "Risk denied: class R5 is forbidden".to_string();
    let denied = receipt(Verdict::Deny { reason }).to_event(TASK, WORKSPACE);
    assert_eq!(denied.event_type, "gateway.call", "Denial is also a call");
    assert_eq!(
        denied.risk,
        EventRisk::Classified(RiskClass::R2),
        "Risk check retains"
    );
    let verdict_of = |event: &Event| event.payload.get("verdict").cloned().unwrap_or_default();
    let allow = receipt(Verdict::Allow).to_event(TASK, WORKSPACE);
    let suspended = receipt(Verdict::Suspended).to_event(TASK, WORKSPACE);
    assert_ne!(verdict_of(&denied), verdict_of(&allow), "Denial ≠ allow");
    let denied_verdict = verdict_of(&denied);
    assert_ne!(
        denied_verdict,
        verdict_of(&suspended),
        "Denial ≠ Suspended (V4)"
    );
}

#[test]
fn receipt_hashes_match_sha256_of_the_bodies() {
    // Given: receipt, hashed fields calculated by test from tel. Then: in payload
    // The SHA-256 hashes of the same keys are located. Searching by value, not by key name: package
    // Calls five keys in the payload, but does not call the hash, and not the hash in the stream.
    // Cannot — otherwise, the call of the invocation is unverifiable.
    let event = receipt(Verdict::Allow).to_event(TASK, WORKSPACE);
    let carries = |want: &str| event.payload.values().any(|value| value == want);
    assert!(carries(&sha256_hex(INPUT.as_bytes())), "No input hash");
    assert!(carries(&sha256_hex(OUTPUT.as_bytes())), "No output hash");
}

#[test]
fn bodies_never_land_in_the_receipt() {
    // Given: a receipt with input and output bodies. Then: none of the values in the payload contains the bodies: a secret from the arguments does not leave the stream.
    // Given: an invocation with an empty output. Then: the receipt bears the canonical SHA-256 of an empty body.
    let event = receipt(Verdict::Allow).to_event(TASK, WORKSPACE);
    let leaks = |body: &str| event.payload.values().any(|value| value.contains(body));
    assert!(
        !leaks(INPUT) && !leaks(OUTPUT),
        "Body in the check: {event:?}"
    );
}

#[test]
fn empty_output_still_hashes() {
    // Given: an invocation with an empty output. Then: the receipt bears the canonical SHA-256 of an empty body.
    // Bodies, not an empty string: `""` It would mean "not counted" and would be
    // indistinguishable from the value, i.e., a fake presence of data.
    const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    let mut r = receipt(Verdict::Allow);
    r.full_output_hash = sha256_hex(b"");
    let event = r.to_event(TASK, WORKSPACE);
    assert!(
        event.payload.values().any(|value| value == EMPTY_SHA256),
        "No empty output hash: {event:?}"
    );
}

#[test]
fn receipt_carries_the_workspace_of_the_calling_side() {
    // Given: A call from another workstation of the federation. Then: The receipt
    // carries exactly the passed value, not a module constant: The substitution looks
    // complete by a receipt, indicates not where the call was made, and in the case of
    // a single workstation, it is impossible to distinguish it from the value — the
    const ELSEWHERE: &str = "ws-second";
    let event = receipt(Verdict::Allow).to_event(TASK, ELSEWHERE);
    assert_eq!(
        event.workspace.as_deref(),
        Some(ELSEWHERE),
        "The check bears the location of the call, not the substitution: {event:?}"
    );
}

// ── M3/packet-15 (F-25) ──
// second place is the case where it differs.
// Five locks below pass through the green session and still distinguish the rule and

/// coincidence: Each calls the broken part that falls (F-25). The verdict string from the stream. The missing key — panic with the name of the event, not
/// Empty line: "key not found" and "verdict empty" — different states (Article 6), and
/// The first line was wrapped around the second, so the check would become a check. `"" == ""`.
fn streamed_verdict(event: &Event) -> &str {
    event.payload.get("verdict").map_or_else(
        || panic!("There is no key for verdict in the payload: {event:?}"),
        String::as_str,
    )
}

#[test]
fn event_id_is_the_call_id_the_receipt_is_written_under() {
    // Given: a call request receipt with an identifier that does not appear anywhere else.
    // Then: `event.id` Exactly this identifier.
    // The bug that catches: in `to_event` instead `self.call_id` Constant value
    // Or neighboring field (`tool`, `module`) All seven scenarios above
    // Green: they pass `payload`, where `call_id` it is separate. And `append`
    // It puts `event.id` in the primary key (sqlite.rs:331), duplicates give `Conflict`
    // (sqlite.rs:340), and the receipt is lost irrevocably — in the second call simply
    // It does not appear, but it looks like "the network is silent."
    const CALL_ID: &str = "call-m3-15-77";
    let mut r = receipt(Verdict::Allow);
    r.call_id = CALL_ID.to_owned();
    let event = r.to_event(TASK, WORKSPACE);
    assert_eq!(
        event.id, r.call_id,
        "Event identifier is the identifier of the call: it is stored by the check: \
         In the primary key of the stream, any substitution mixes two different calls into one record: \
         The second check is lost without a trace."
    );
}

#[test]
fn every_denial_reason_stays_distinguishable_in_the_stream() {
    // Given: two refusals with different reasons — denial by risk class and denial.
    // rights. Then: lines `payload["verdict"]` differ, and each has
    // a text that is its own reason.
    // The bug that catches: a wrapped encoder — `format!("{:?}")` replaced with
    // `"allow"/"deny"/"suspended"`Both reasons yield the same line `deny` is
    // exactly the naive `to_lowercase`that the commit `f4195a0` announces
    // defeated. The string format is not fixed: any encoding that preserves
    // reasons, passes. Reasons are taken without quotes and line breaks — `Debug`
    // they are escaped, and then substring checks would fail due to loss of reasons.
    const BY_RISK: &str = "policy_denied: class R5 is denied by policy";
    const BY_PERMISSION: &str = "no read permission on registry: permission denied";
    let by_risk_event = receipt(Verdict::Deny {
        reason: BY_RISK.to_owned(),
    })
    .to_event(TASK, WORKSPACE);
    let by_permission_event = receipt(Verdict::Deny {
        reason: BY_PERMISSION.to_owned(),
    })
    .to_event(TASK, WORKSPACE);
    let by_risk = streamed_verdict(&by_risk_event);
    let by_permission = streamed_verdict(&by_permission_event);
    assert_ne!(
        by_risk, by_permission,
        "two reasons for refusal combined into one line: investigation stops \
         distinguish \"policy denied\" from \"no permission\": no way to fix"
    );
    assert!(
        by_risk.contains(BY_RISK),
        "risk reason text did not reach the stream {by_risk}"
    );
    assert!(
        by_permission.contains(BY_PERMISSION),
        "permission reason text did not reach the stream {by_permission}"
    );
}

#[test]
fn payload_carries_the_duration_of_the_call() {
    // Given: receipt with duration different from fixture. Then: in payload,
    // key `duration_ms` and exactly this duration
    // Crash, caught: line `payload.insert("duration_ms", …)` Removed
    // (key released) or filled with a foreign field. Field without a key falls out of
    // End-to-end acceptance, and the drop-off is indistinguishable from "never being measured".
    // Both explanations seem equally plausible.
    const DURATION_MS: u64 = 4242;
    let mut r = receipt(Verdict::Allow);
    r.duration_ms = DURATION_MS;
    let event = r.to_event(TASK, WORKSPACE);
    assert_eq!(
        event.payload.get("duration_ms").map(String::as_str),
        Some(DURATION_MS.to_string().as_str()),
        "duration must be in the key under its own: without it \
         call time cannot be restored, lost field is read as \
         \"never measured\""
    );
}

#[test]
fn each_hash_sits_under_its_own_key() {
    // Given: a receipt with different input and output bodies, so the hashes are different.
    // Then: under `empty_input_digest` lies sha256 of the INPUT. `full_output_hash` —
    // End-to-end acceptance.
    // Key exchange failure detection. `empty_input_digest` ↔ `full_output_hash`.
    // Search by value (scenario above) does not see: both hash strings are still present in the payload.
    // All seven previous scenarios are green. The response is being checked against the artifact.
    // It is being verified. `full_output_hash` After the exchange, it compares the output with the output.
    // It actually confirms the substitution instead of catching it.
    let empty_input_digest = sha256_hex(INPUT.as_bytes());
    let full_output_hash = sha256_hex(OUTPUT.as_bytes());
    let event = receipt(Verdict::Allow).to_event(TASK, WORKSPACE);
    assert_eq!(
        event.payload.get("empty_input_digest"),
        Some(&empty_input_digest),
        "under the key of the entry lies a digest of an empty body, not an entry's hash: bodies of the entry \
         There are no layers, but if the keys were swapped, the comparison with the artifact would not go as planned. \
         The body, and the discrepancy would remain invisible."
    );
    assert_eq!(
        event.payload.get("full_output_hash"),
        Some(&full_output_hash),
        "At the key exit, there is a hash of the full body output: it is through this hash that the artifact compares with the response. \
         Replacement makes the comparison green on any output."
    );
}

#[test]
fn event_carries_the_timestamp_of_the_call() {
    // Given: a receipt with a time of call, different from the fixture one. Then: `event.ts` —
    // This time.
    // The failure it catches: `ts: String::new()` (or hard-coded time) in
    // `to_event`. Stream selection is ordered by `(ts, id)`Therefore, it's empty `ts` —
    // It's not a "careless tag", but a sorting that rearranges events
    // Relative to the real order; by the second component (`id`The order is already established.
    // It cannot be restored.
    const TS: &str = "2027-01-02T03:04:05Z";
    let mut r = receipt(Verdict::Allow);
    r.ts = TS.to_owned();
    let event = r.to_event(TASK, WORKSPACE);
    assert_eq!(
        event.ts, TS,
        "The time of the call must reach the event: through it, the stream is ordered, and \
         Empty time turns the order of events into a random, indistinguishable mess. \
         With the real."
    );
}
