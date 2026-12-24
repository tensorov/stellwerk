//! RED specification for the runner: JSON stream Pi becomes domain events.
//!
//! Verdict distinguishes the reason for refusal: `InvalidLoop`, `InvalidNoToolSteps`,
//! `InvalidTooFewTurns` — different states, not one flag (law 6). Thresholds —
//! silence `scripts/worker/dispatch.conf:73–75`.
//!
//! The SUBMITTER (packet-09, §3): Pi does not call, strings are set by test, and
//! strings must not be JSON. `MalformedLine`Import is public API, not `#[path]`:
//! the second copy of the module would be compiled and the re-export left unverified (F-14).

use std::cell::Cell;
use std::future::{ready, Future};
use std::path::Path;
use std::pin::Pin;

use stellwerk_core::contract::{
    DataClass, Event, ModelBinding, PolicyLevel, RetentionClass, RiskClass,
};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::evidence::{tool_attestation, EvidenceEntry, EvidenceLedger, LedgerError};
use stellwerk_task::runner::{
    run_once, run_once_resuming, Call, CallAttempt, CallVerdict, ExecOutcome, ResumeOutcome,
    RiskRegistry, Worker, WorkerError,
};
use stellwerk_task::runner::{stop_reason_from, StopFacts};
use stellwerk_task::runner::{verdict_for, Progress, StopReason, Verdict};
use stellwerk_task::runner::{EventSource, RunnerError};

/// Strings of the real stream Pi: format from `scripts/worker/tests/run.sh:41-60`.
const SESSION: &str =
    r#"{"type":"session","version":3,"id":"fix","timestamp":"2026-09-27T00:00:00Z"}"#;
const TURN_END: &str = r#"{"type":"turn_end","toolResults":[],"message":{"stopReason":"stop","usage":{"input":1000,"cacheRead":9000,"cacheWrite":0}}}"#;
const TOOL_START: &str = r#"{"type":"tool_execution_start","toolCallId":"t1","toolName":"bash"}"#;
const NOT_JSON: &str = "{not json";

#[test]
fn clean_run_with_one_step_and_two_turns_is_valid() {
    assert_eq!(verdict_for(StopReason::Stop, 1, 2), Verdict::Valid);
}

#[test]
fn error_stop_is_invalid_because_stop_is_not_ok() {
    let v = verdict_for(StopReason::Error, 1, 2);
    assert_eq!(v, Verdict::InvalidLoop);
    assert_ne!(v, Verdict::InvalidNoToolSteps);
}

#[test]
fn zero_tool_steps_is_its_own_reason() {
    let bad = verdict_for(StopReason::Stop, 0, 2);
    assert_eq!(bad, Verdict::InvalidNoToolSteps, "No action.");
}

#[test]
fn one_turn_is_its_own_reason() {
    let v = verdict_for(StopReason::Stop, 1, 1);
    assert_eq!(v, Verdict::InvalidTooFewTurns);
}

// --- F-18a: the reason for stopping is derived from the facts of the process, not invented ---

#[test]
fn our_timeout_with_zero_code_and_no_name_is_timeout() {
    let f = StopFacts {
        timed_out: true,
        exit_code: 0,
        named: None,
    };
    assert_eq!(stop_reason_from(f), StopReason::Timeout);
}

#[test]
fn nonzero_code_outranks_named_stop() {
    let f = StopFacts {
        timed_out: false,
        exit_code: 1,
        named: Some(StopReason::Stop),
    };
    let reason = stop_reason_from(f);
    assert_eq!(
        reason,
        StopReason::Error,
        "Provider said stop, process crashed."
    );
    assert_ne!(
        reason,
        StopReason::Stop,
        "The word \"stream\" does not interrupt the return code."
    );
}

#[test]
fn named_reason_at_exit_zero_survives_verbatim() {
    for named in [StopReason::Stop, StopReason::Error, StopReason::Aborted] {
        let f = StopFacts {
            timed_out: false,
            exit_code: 0,
            named: Some(named),
        };
        assert_eq!(stop_reason_from(f), named, "Provider named — exactly this.");
    }
}

#[test]
fn our_timeout_outranks_nonzero_code() {
    let f = StopFacts {
        timed_out: true,
        exit_code: 3,
        named: Some(StopReason::Stop),
    };
    let reason = stop_reason_from(f);
    assert_eq!(
        reason,
        StopReason::Timeout,
        "The run we killed is not successful."
    );
    assert_ne!(
        reason,
        StopReason::Error,
        "The return code does not cancel our timeout."
    );
}

#[test]
fn silent_exit_zero_is_unreported_and_never_stop() {
    let f = StopFacts {
        timed_out: false,
        exit_code: 0,
        named: None,
    };
    let reason = stop_reason_from(f);
    assert_eq!(
        reason,
        StopReason::Unreported,
        "The stream was silent when the code was 0."
    );
    assert_ne!(
        reason,
        StopReason::Stop,
        "Code 0 is not evidence that the model made it."
    );
}

#[test]
fn unreported_is_distinguishable_by_variant_not_only_by_verdict() {
    for other in [
        StopReason::Stop,
        StopReason::Error,
        StopReason::Timeout,
        StopReason::Aborted,
    ] {
        assert_ne!(
            StopReason::Unreported,
            other,
            "The reason is visible in the evidence for the variant."
        );
    }
    assert_eq!(
        verdict_for(StopReason::Unreported, 1, 2),
        verdict_for(StopReason::Error, 1, 2),
        "The verdict matches — it distinguishes exactly the variant."
    );
}

#[test]
fn unreported_run_is_never_valid() {
    let v = verdict_for(StopReason::Unreported, 1, 2);
    assert_eq!(
        v,
        Verdict::InvalidLoop,
        "Silence is an anomaly, the gate must reject it."
    );
    assert_ne!(v, Verdict::Valid, "Unreported passed as a success.");
}

// --- F-18b: counters are provided by validity_gate.py, donor sets are measured ---

#[test]
fn only_tool_execution_start_adds_a_step_and_turn_end_adds_none() {
    let mut p = Progress::default();
    p.absorb(SESSION).expect("Session is not an error.");
    assert_eq!(p.tool_steps, 0, "Session is not counted step by step.");
    p.absorb(TURN_END).expect("End of session is resolved.");
    assert_eq!(
        p.tool_steps, 0,
        "End of session step does not give — also in gate."
    );
    assert_eq!(
        p.turns, 0,
        "Session is a message_end, not the end of the session."
    );
    p.absorb(TOOL_START).expect("Tool starts to be resolved.");
    assert_eq!(
        p.tool_steps, 1,
        "Only tool_execution_start is a step donor."
    );
    p.absorb(TOOL_START).expect("Tool starts to be resolved.");
    assert_eq!(p.tool_steps, 2, "Second step gives, not again one.");
    assert_eq!(p.turns, 0, "None of them is a step.");
}

/// Excerpt from a calibration trace: donor event order plus usage and stopReason
/// values, with payload fields omitted. It pins the usage arithmetic shared with
/// the validity gate and the final declared stop.
const CANARY_EXCERPT: &str = r#"
{"type":"message_end","message":{"role":"system"}}
{"type":"message_end","message":{"role":"user"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":4497,"output":134,"cacheRead":0,"cacheWrite":0,"totalTokens":4631},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-a85b66d5f65c6891","toolName":"bash"}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-a2568af76dbd9335","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":4497,"output":134,"cacheRead":0,"cacheWrite":0,"totalTokens":4631},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":977,"output":218,"cacheRead":4192,"cacheWrite":0,"totalTokens":5387},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-ab0ff1a37bdcddf4","toolName":"bash"}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-bc3c17913b1843eb","toolName":"bash"}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-874b3632b06d1b75","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":977,"output":218,"cacheRead":4192,"cacheWrite":0,"totalTokens":5387},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1403,"output":253,"cacheRead":4192,"cacheWrite":0,"totalTokens":5848},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-a1b2563812c0be23","toolName":"read"}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-8216b3c1617e7dd3","toolName":"read"}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-acea26f03ca19e01","toolName":"read"}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-b484553a9dcc4ab2","toolName":"read"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1403,"output":253,"cacheRead":4192,"cacheWrite":0,"totalTokens":5848},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":3016,"output":94,"cacheRead":4192,"cacheWrite":0,"totalTokens":7302},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-bf5c180a556f430f","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":3016,"output":94,"cacheRead":4192,"cacheWrite":0,"totalTokens":7302},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1446,"output":1220,"cacheRead":6288,"cacheWrite":0,"totalTokens":8954},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-9bd80bf44ef9bcff","toolName":"write"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1446,"output":1220,"cacheRead":6288,"cacheWrite":0,"totalTokens":8954},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":631,"output":115,"cacheRead":8384,"cacheWrite":0,"totalTokens":9130},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-8b66a046ca8bde0d","toolName":"write"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":631,"output":115,"cacheRead":8384,"cacheWrite":0,"totalTokens":9130},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":807,"output":80,"cacheRead":8384,"cacheWrite":0,"totalTokens":9271},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-a7503cf81bff34b8","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":807,"output":80,"cacheRead":8384,"cacheWrite":0,"totalTokens":9271},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1231,"output":200,"cacheRead":8384,"cacheWrite":0,"totalTokens":9815},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-aced9070c499c8f1","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1231,"output":200,"cacheRead":8384,"cacheWrite":0,"totalTokens":9815},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1498,"output":70,"cacheRead":8384,"cacheWrite":0,"totalTokens":9952},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-9bfd8f06b1a01a40","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1498,"output":70,"cacheRead":8384,"cacheWrite":0,"totalTokens":9952},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1659,"output":84,"cacheRead":8384,"cacheWrite":0,"totalTokens":10127},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-ab9305f8d21f8b4e","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1659,"output":84,"cacheRead":8384,"cacheWrite":0,"totalTokens":10127},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":4391,"output":631,"cacheRead":8384,"cacheWrite":0,"totalTokens":13406},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-9f05dc0110500cd6","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":4391,"output":631,"cacheRead":8384,"cacheWrite":0,"totalTokens":13406},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":897,"output":688,"cacheRead":12576,"cacheWrite":0,"totalTokens":14161},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-a73d76a2dd05056b","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":897,"output":688,"cacheRead":12576,"cacheWrite":0,"totalTokens":14161},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1652,"output":197,"cacheRead":12576,"cacheWrite":0,"totalTokens":14425},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-8e907629cc5d808d","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1652,"output":197,"cacheRead":12576,"cacheWrite":0,"totalTokens":14425},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1916,"output":76,"cacheRead":12576,"cacheWrite":0,"totalTokens":14568},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-9c73e08cd01a51f2","toolName":"read"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1916,"output":76,"cacheRead":12576,"cacheWrite":0,"totalTokens":14568},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":3185,"output":1653,"cacheRead":12576,"cacheWrite":0,"totalTokens":17414},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-bbf42134d7525d70","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":3185,"output":1653,"cacheRead":12576,"cacheWrite":0,"totalTokens":17414},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":713,"output":76,"cacheRead":16768,"cacheWrite":0,"totalTokens":17557},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-bb0f432153ec7f9b","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":713,"output":76,"cacheRead":16768,"cacheWrite":0,"totalTokens":17557},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":880,"output":73,"cacheRead":16768,"cacheWrite":0,"totalTokens":17721},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-b59e5c89652b1ba2","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":880,"output":73,"cacheRead":16768,"cacheWrite":0,"totalTokens":17721},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1689,"output":572,"cacheRead":16768,"cacheWrite":0,"totalTokens":19029},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-9604104162ded4d9","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1689,"output":572,"cacheRead":16768,"cacheWrite":0,"totalTokens":19029},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":232,"output":94,"cacheRead":18864,"cacheWrite":0,"totalTokens":19190},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-b15cd9730de1465c","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":232,"output":94,"cacheRead":18864,"cacheWrite":0,"totalTokens":19190},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1218,"output":1338,"cacheRead":18864,"cacheWrite":0,"totalTokens":21420},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-be92a397d003625f","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1218,"output":1338,"cacheRead":18864,"cacheWrite":0,"totalTokens":21420},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":527,"output":73,"cacheRead":20960,"cacheWrite":0,"totalTokens":21560},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-877ddc60c891c8dc","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":527,"output":73,"cacheRead":20960,"cacheWrite":0,"totalTokens":21560},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1287,"output":1183,"cacheRead":20960,"cacheWrite":0,"totalTokens":23430},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-a4bcee0a7616f08c","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1287,"output":1183,"cacheRead":20960,"cacheWrite":0,"totalTokens":23430},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":441,"output":73,"cacheRead":23056,"cacheWrite":0,"totalTokens":23570},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-8ec7cdc7291a3825","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":441,"output":73,"cacheRead":23056,"cacheWrite":0,"totalTokens":23570},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":2410,"output":1306,"cacheRead":23056,"cacheWrite":0,"totalTokens":26772},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-8a1dcba790fff0d6","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":2410,"output":1306,"cacheRead":23056,"cacheWrite":0,"totalTokens":26772},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":1687,"output":73,"cacheRead":25152,"cacheWrite":0,"totalTokens":26912},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-bf029ee2716d7237","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":1687,"output":73,"cacheRead":25152,"cacheWrite":0,"totalTokens":26912},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":2647,"output":1455,"cacheRead":25152,"cacheWrite":0,"totalTokens":29254},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-9accd11a18b56b98","toolName":"edit"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":2647,"output":1455,"cacheRead":25152,"cacheWrite":0,"totalTokens":29254},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":2073,"output":73,"cacheRead":27248,"cacheWrite":0,"totalTokens":29394},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-b8c8da94c9cebb64","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":2073,"output":73,"cacheRead":27248,"cacheWrite":0,"totalTokens":29394},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":495,"output":133,"cacheRead":29344,"cacheWrite":0,"totalTokens":29972},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-88c19e516b23e97a","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":495,"output":133,"cacheRead":29344,"cacheWrite":0,"totalTokens":29972},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":29325,"output":89,"cacheRead":0,"cacheWrite":0,"totalTokens":29414},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-96fb2df715723977","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":29325,"output":89,"cacheRead":0,"cacheWrite":0,"totalTokens":29414},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":161,"output":74,"cacheRead":29344,"cacheWrite":0,"totalTokens":29579},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-b00ab21237b87725","toolName":"read"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":161,"output":74,"cacheRead":29344,"cacheWrite":0,"totalTokens":29579},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":29589,"output":63,"cacheRead":0,"cacheWrite":0,"totalTokens":29652},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-be0c817bfdedc240","toolName":"read"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":29589,"output":63,"cacheRead":0,"cacheWrite":0,"totalTokens":29652},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":371,"output":86,"cacheRead":29344,"cacheWrite":0,"totalTokens":29801},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-93d153d96f37f8bb","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":371,"output":86,"cacheRead":29344,"cacheWrite":0,"totalTokens":29801},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":490,"output":69,"cacheRead":29344,"cacheWrite":0,"totalTokens":29903},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-a3a850d49eca0988","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":490,"output":69,"cacheRead":29344,"cacheWrite":0,"totalTokens":29903},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":627,"output":127,"cacheRead":29344,"cacheWrite":0,"totalTokens":30098},"stopReason":"toolUse"}}
{"type":"tool_execution_start","toolCallId":"chatcmpl-tool-8c1bc459c561bec9","toolName":"bash"}
{"type":"message_end","message":{"role":"toolResult"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":627,"output":127,"cacheRead":29344,"cacheWrite":0,"totalTokens":30098},"stopReason":"toolUse"}}
{"type":"message_end","message":{"role":"assistant","usage":{"input":29746,"output":153,"cacheRead":0,"cacheWrite":0,"totalTokens":29899},"stopReason":"stop"}}
{"type":"turn_end","message":{"role":"assistant","usage":{"input":29746,"output":153,"cacheRead":0,"cacheWrite":0,"totalTokens":29899},"stopReason":"stop"}}
"#;

#[test]
fn real_canary_trace_replay_gives_the_same_numbers_as_validity_gate() {
    let mut p = Progress::default();
    let mut f = Fake::of_lines(CANARY_EXCERPT);
    p.drain(&mut f).expect("Extraction is resolved completely.");
    // Numbers - output `validity_gate.py --jsonl canary-packet-03-20260927-090729.jsonl.gz`.
    assert_eq!(
        p.tool_steps, 40,
        "tool_execution_start, not the end of the session."
    );
    assert_eq!(p.turns, 77, "There are more steps than session ends.");
    assert_eq!(
        p.total_input_tokens, 655_622,
        "message.usage all turn_end: input 135 814 + cacheRead 519 808"
    );
    assert!(
        p.total_input_tokens > 29_971,
        "usage incremental (maximum on event 29 971) — runner accumulates, not takes the last: discrepancy with the gate was in the donor set, not in arithmetic \
         tail of the trace declared success"
    );

    // The reason was chosen to make the difference between counters visible without its involvement:
    // The last `turn_end` declares: `stop`, and the difference was even on the 34 previous runs.
    assert_eq!(
        p.stop_reason,
        Some(StopReason::Stop),
        "clean stream is read"
    );
}

#[test]
fn clean_stream_through_fake_executor_counts_its_steps() {
    let mut p = Progress::default();
    let mut f = Fake::of(&[SESSION, TOOL_START, TOOL_START, TURN_END]);
    p.drain(&mut f).expect("stream is clean");
    assert_eq!(p.tool_steps, 2, "at each tool_execution_start");
    assert_eq!(p.stop_reason, Some(StopReason::Stop), "reason named");
}

#[test]
fn malformed_line_is_its_own_state_and_does_not_vanish() {
    let mut p = Progress::default();
    let mut f = Fake::of(&[TOOL_START, NOT_JSON, TOOL_START]);
    let refused = p.drain(&mut f).expect_err("line visible");
    match refused {
        RunnerError::MalformedLine { line_no, line } => {
            assert_eq!(line_no, 2, "broken — second, numbering starts from one");
            assert_eq!(line, NOT_JSON, "text saved: it cannot be lost");
        }
        other => panic!("End-to-end acceptance not rejected by the sandbox. {other:?}"),
    }
    assert_eq!(p.tool_steps, 1, "Step skipped; skip would allow 2.");
}

struct Fake(std::vec::IntoIter<String>);

impl Fake {
    fn of(lines: &[&str]) -> Self {
        let owned: Vec<String> = lines.iter().map(|s| s.to_string()).collect();
        Self(owned.into_iter())
    }

    /// The stream from one multi-line block is like a cutout of the track:
    fn of_lines(block: &str) -> Self {
        Self(
            block
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(str::to_string)
                .collect::<Vec<String>>()
                .into_iter(),
        )
    }
}

impl EventSource for Fake {
    fn next_line(&mut self) -> Option<String> {
        self.0.next()
    }
}

// --- O02: `Suspended` and `Deny` - different states with different reasons in evidence ---

/// There should be no runs in any case: the counter is separated from the fact of recording, otherwise:
/// "Worker not called" would have passed even with a silent runner.
struct FakeWorker {
    launches: Cell<usize>,
    registry: TestRegistry,
}

impl FakeWorker {
    fn new() -> Self {
        Self {
            launches: Cell::new(0),
            registry: TestRegistry,
        }
    }
}

type Exec<'a> = Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + 'a>>;

impl Worker for FakeWorker {
    fn exec(&self, _workspace_ref: &str, _call: &Call) -> Exec<'_> {
        self.launches.set(self.launches.get() + 1);
        Box::pin(ready(Ok(ExecOutcome {
            output: String::new(),
        })))
    }

    fn spawned(&self) -> usize {
        self.launches.get()
    }

    fn registry(&self) -> &dyn RiskRegistry {
        &self.registry
    }
}

/// The trusted registry: the risk comes from here, not from self-declaration of the call.
struct TestRegistry;

impl RiskRegistry for TestRegistry {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
        match (tool, module) {
            ("r2", "fs") => Ok(ToolRisk::Classified(RiskClass::R2)),
            _ => Err(PermissionError::TableIncomplete {
                risk: RiskClass::R0,
            }),
        }
    }
}

/// Binding, allowing `Public`The refusal would mask a difference between "not to ask" and "policy forbids".
/// between "not to ask" and "policy forbids".
fn holds_any_data() -> ModelBinding {
    ModelBinding {
        id: "b".into(),
        provider: "neuraldeep".into(),
        model_id: "m".into(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 200_000,
        max_output: 8_000,
        budget_tokens_per_task: 43_000,
    }
}

fn attempt(task: &str, interactive: bool, caller: PolicyLevel) -> CallAttempt {
    CallAttempt {
        task_id: task.into(),
        call: Call {
            tool: "r2".into(),
            module: "fs".into(),
            risk: ToolRisk::Classified(RiskClass::R2),
            data: DataClass::Public,
            model: holds_any_data(),
            interactive,
        },
        caller,
        workspace_ref: "ws-stellwerk".into(),
    }
}

/// One and the same non-interactive R2 call: `end-to-end acceptance` `L3Maintainer` to ask someone, so
/// `Suspended`; `L2Contributor` There is no level, so `Deny` for another reason.
/// The test catches the merging of two facts, not a separate refusal.
#[tokio::test]
async fn suspended_and_deny_are_distinct() {
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = FakeWorker::new();
    let task = "t-o02";
    let waiting = attempt(task, false, PolicyLevel::L3Maintainer);
    let refused = attempt(task, false, PolicyLevel::L2Contributor);

    let paused = run_once(&waiting, &worker, &store).await.expect("Pause.");
    let denied = run_once(&refused, &worker, &store).await.expect("Refusal.");
    assert_eq!(paused, CallVerdict::Suspended, "No one can answer.");
    assert!(matches!(denied, CallVerdict::Deny { .. }), "{denied:?}");
    assert_eq!(
        worker.spawned(),
        0,
        "Neither pause nor refusal starts workers."
    );

    let seen = store.list_by_task(task).await.expect("Sampling.");
    let event_for = |caller: &str| -> &Event {
        seen.iter()
            .find(|event| {
                event.event_type == "run.call"
                    && event.payload.get("caller").map(String::as_str) == Some(caller)
            })
            .unwrap_or_else(|| panic!("No receipt for. {caller}: {seen:?}"))
    };
    let paused_event = event_for("L3Maintainer");
    let denied_event = event_for("L2Contributor");

    // The statuses are exactly the names that production writes.`CallStatus::name`).
    assert_eq!(
        paused_event.payload.get("status").map(String::as_str),
        Some("Suspended"),
        "Pause not recorded in its status."
    );
    assert_eq!(
        denied_event.payload.get("status").map(String::as_str),
        Some("Denied"),
        "Refusal not recorded in its status."
    );
    assert_ne!(
        paused_event.payload.get("status"),
        denied_event.payload.get("status"),
        "Statuses collapsed."
    );

    let paused_reason = paused_event
        .payload
        .get("reason")
        .expect("Pause without reason.");
    let denied_reason = denied_event
        .payload
        .get("reason")
        .expect("No reason for refusal");
    assert!(
        !paused_reason.trim().is_empty(),
        "The reason for the pause is empty"
    );
    assert!(
        !denied_reason.trim().is_empty(),
        "The reason for refusal is empty"
    );
    assert_ne!(paused_reason, denied_reason, "Reasons have merged");
}

// --- V2-03: Resumption is resolved by the evidence status before the worker starts ---

const RESUME_TASK: &str = "t-resume";
const RESUME_TS: &str = "2026-11-10T00:00:00Z";

/// The registry, allowing R0: needed, to `Allow` Reached the REAL RUN request.
/// Counters show the number of runs.
#[derive(Default)]
struct AllowRegistry;

impl RiskRegistry for AllowRegistry {
    fn risk_of(&self, _tool: &str, _module: &str) -> Result<ToolRisk, PermissionError> {
        Ok(ToolRisk::Classified(RiskClass::R0))
    }
}

/// Counting worker: The number of runs is separated from the fact of event recording, so
/// "Worker not called" cannot be removed from the absence of a receipt.
#[derive(Default)]
struct AllowWorker {
    launches: Cell<usize>,
    registry: AllowRegistry,
}

impl Worker for AllowWorker {
    fn exec(&self, _workspace_ref: &str, _call: &Call) -> Exec<'_> {
        self.launches.set(self.launches.get() + 1);
        Box::pin(ready(Ok(ExecOutcome {
            output: String::new(),
        })))
    }

    fn spawned(&self) -> usize {
        self.launches.get()
    }

    fn registry(&self) -> &dyn RiskRegistry {
        &self.registry
    }
}

fn allow_attempt(task: &str) -> CallAttempt {
    CallAttempt {
        task_id: task.into(),
        call: Call {
            tool: "r0".into(),
            module: "fs".into(),
            risk: ToolRisk::Classified(RiskClass::R0),
            data: DataClass::Public,
            model: holds_any_data(),
            interactive: false,
        },
        caller: PolicyLevel::L2Contributor,
        workspace_ref: "ws-stellwerk".into(),
    }
}

/// The last gate in the chain: the test sets the status of evidence, not the storage.
struct VecLedger(Vec<EvidenceEntry>);

impl EvidenceLedger for VecLedger {
    fn append(&mut self, _entry: &EvidenceEntry) -> Result<(), LedgerError> {
        Ok(())
    }

    fn entries(&self, _task_id: &str) -> Vec<EvidenceEntry> {
        self.0.clone()
    }
}

#[tokio::test]
async fn resume_unattested_proceeds_and_runs_worker_exactly_once() {
    // Given: an empty ledger — nothing to present.
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = AllowWorker::default();
    let ledger = VecLedger(Vec::new());

    // When: a non-validated run is resumed.
    let outcome = run_once_resuming(&allow_attempt(RESUME_TASK), &worker, &store, &ledger)
        .await
        .expect("Restart.");

    // Then: the run continues and the worker is started exactly once.
    assert_eq!(outcome, ResumeOutcome::Proceeded(CallVerdict::Allow));
    assert_eq!(worker.spawned(), 1, "Untested run — exactly one run");
}

#[tokio::test]
async fn resume_attested_without_validation_does_not_run_worker() {
    // Given: an evidence is present, but no human solution.
    let store = SqliteStore::open(Path::new(":memory:")).expect("Open.");
    let worker = AllowWorker::default();
    let ledger = VecLedger(vec![tool_attestation(
        RESUME_TASK,
        "e-tool",
        "cargo test",
        "h-tool",
        RESUME_TS,
    )]);

    // When: the run is resumed.
    let outcome = run_once_resuming(&allow_attempt(RESUME_TASK), &worker, &store, &ledger)
        .await
        .expect("Restart.");

    // Then: the result is waiting for the human, the worker does not start.
    assert_eq!(outcome, ResumeOutcome::AwaitingHumanValidation);
    assert_eq!(
        worker.spawned(),
        0,
        "No human intervention restarts the run"
    );
}
