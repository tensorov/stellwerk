//! GREEN M5/packet-18a — threshold 75% as a code, not a string in acceptance
//!
//! Contract number — `mutants.out/outcomes.json`, and format taken from source 27.1.0:
//! counters `LabOutcome` essence `usize` (outcome.rs:60-72); `end_time` Only fills
//! into a separate column, and `finish()` (output.rs:247), although the file is rewritten after each scenario
//! (output.rs:199-206); `add()` Places each mutant exactly in one bucket, and `Failure`
//! Increases `total_mutants` And none of the counters (outcome.rs:92-105). From this, there are three checks
//! Integrity: version format, `end_time`, sum of counters. Counter is integer:
//! `4/5*100` In f64, this is 80.00000000000001. Cargo-mutants' code in the solution does not participate:
//! (outcome.rs:110-125) asks "is there an uncaught" `exit_code()` (outcome.rs:110-125) asks "is there an uncaught
//! mutant, not "a threshold has been reached". There are no measurements cargo-mutants — too long, all
//! gait on fixtures.

use serde_json::Value;
use std::fs;
use std::path::Path;

/// Acceptance threshold — owner's decision (ADR-0019): 75%, not in the arguments.
const REQUIRED_THRESHOLD: u32 = 75;
/// Gate lives only on critical hardware; `stellwerk-store` diagnostic.
const CRITICAL_CRATES: [&str; 2] = ["stellwerk-gateway", "stellwerk-task"];
const TASK: &str = "stellwerk-task";
const ARTIFACT: &str = "mutants.out/outcomes.json";
const VERSION: &str = "\"cargo_mutants_version\":\"27.1.0\",";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counts {
    caught: u64,
    missed: u64,
    timeout: u64,
    /// Without the denominator: the trait-impl body replacement on `Default::default()` does not compile.
    unviable: u64,
    success: u64,
    total: u64,
}

#[derive(Debug, PartialEq, Eq)]
enum GateError {
    NotCritical(String),
    NoArtifact(String),
    Malformed(String),
    Incomplete(String),
}

/// Zero viable mutants is N/A, not 0% and not 100%There are no measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decision {
    Pass,
    Fail,
    NotApplicable,
}

#[derive(Debug, PartialEq, Eq)]
struct Gate {
    decision: Decision,
    /// 100% complete; `None` This is N/A.
    hundredths: Option<u32>,
    /// The percentage of unviable across the entire run; `None` This is N/A.
    unviable_share: Option<u32>,
    message: String,
}

/// The input to the gate: the cargo-mutants run directory and return code, which is not involved in the solution and is only carried over to diagnostics.
/// In hundredths, rounded:
struct Run<'a> {
    outcomes: &'a Path,
    tool_exit: i32,
}

/// `caught / (caught + missed + timeout) * 100` Not related to the denominator: `unviable`
/// Not related to the denominator: `timeout` Not related to the denominator: `caught`.
fn score_hundredths(c: Counts) -> Option<u32> {
    let denom = c.caught + c.missed + c.timeout;
    if denom == 0 {
        return None;
    }
    let scaled = (c.caught * 10_000 + denom / 2) / denom;
    debug_assert!(scaled <= 10_000, "percentage does not exceed 100%");
    Some(scaled as u32)
}

/// The percentage of unviable across the entire run in hundredths: denominator is `total` All mutants, not survivors.
/// Observation size, threshold not set, verdict not involved.
fn unviable_share_hundredths(c: Counts) -> Option<u32> {
    if c.total == 0 {
        return None;
    }
    let scaled = (c.unviable * 10_000 + c.total / 2) / c.total;
    Some(scaled as u32)
}

/// Comparison: exactly at the threshold, PASS, not FAIL.
fn decide(hundredths: Option<u32>, threshold: u32) -> Decision {
    match hundredths {
        None => Decision::NotApplicable,
        Some(h) if h >= threshold * 100 => Decision::Pass,
        Some(_) => Decision::Fail,
    }
}

/// Lowering the threshold is rejected, not applied; above 100, not achievable, so also.
fn threshold(percent: u32) -> Result<u32, GateError> {
    match percent {
        REQUIRED_THRESHOLD..=100 => Ok(percent),
        other => Err(GateError::Malformed(format!(
            "threshold {other}% Rejected: mutation_threshold package = {REQUIRED_THRESHOLD}%"
        ))),
    }
}

fn parse_outcomes(raw: &str) -> Result<Counts, GateError> {
    let v: Value = serde_json::from_str(raw).map_err(|e| GateError::Malformed(e.to_string()))?;
    // Version is part of the contract: unknown format is lack of measurement, not zero.
    let version = v.get("cargo_mutants_version").and_then(Value::as_str);
    if version.is_none() {
        return Err(GateError::Malformed("No cargo_mutants_version".to_owned()));
    }
    match v.get("end_time") {
        None | Some(Value::Null) => {
            return Err(GateError::Incomplete("End time is empty".to_owned()))
        }
        Some(_) => {}
    }
    let n = |key: &str| -> Result<u64, GateError> {
        let counter = v.get(key).and_then(Value::as_u64);
        counter.ok_or_else(|| GateError::Malformed(format!("Field {key} Count is not usize")))
    };
    let c = Counts {
        caught: n("caught")?,
        missed: n("missed")?,
        timeout: n("timeout")?,
        unviable: n("unviable")?,
        success: n("success")?,
        total: n("total_mutants")?,
    };
    // Each mutant in exactly one bucket, otherwise part of the run unattributed and count incomplete.
    let buckets = c.caught + c.missed + c.timeout + c.unviable + c.success;
    if buckets != c.total {
        return Err(GateError::Incomplete(format!(
            "total_mutants={} Not equal to sum of counters{buckets}",
            c.total
        )));
    }
    Ok(c)
}

fn gate(run: &Run<'_>, crate_name: &str, percent: u32) -> Result<Gate, GateError> {
    let threshold = threshold(percent)?;
    if !CRITICAL_CRATES.contains(&crate_name) {
        return Err(GateError::NotCritical(crate_name.to_owned()));
    }
    let raw = fs::read_to_string(run.outcomes.join(ARTIFACT))
        .map_err(|e| GateError::NoArtifact(e.to_string()))?;
    let counts = parse_outcomes(&raw)?;
    let hundredths = score_hundredths(counts);
    let unviable_share = unviable_share_hundredths(counts);
    let decision = decide(hundredths, threshold);
    let reached = hundredths.map_or_else(|| "No measurements".to_owned(), show_percent);
    let unviable_reached = unviable_share.map_or_else(|| "N/A".to_owned(), show_percent);
    let label = match decision {
        Decision::Pass => "PASS",
        Decision::Fail => "FAIL",
        Decision::NotApplicable => "N/A",
    };
    let message = format!(
        "{label} {crate_name}: {reached} Beyond the threshold {}; caught {}, missed {}, timeout {}, \
         unviable {} Outside the denominator, fraction {unviable_reached}; cargo-mutants code {} In the solution \
         Does not participate",
        show_percent(threshold * 100),
        counts.caught,
        counts.missed,
        counts.timeout,
        counts.unviable,
        run.tool_exit,
    );
    Ok(Gate {
        decision,
        hundredths,
        unviable_share,
        message,
    })
}

fn show_percent(h: u32) -> String {
    format!("{}.{:02}%", h / 100, h % 100)
}

/// `outcomes.json` Real field set. `LabOutcome`.
fn outcome_json(caught: u64, missed: u64, timeout: u64, unviable: u64) -> String {
    serde_json::json!({
        "caught": caught, "missed": missed, "timeout": timeout, "unviable": unviable,
        "success": 0, "total_mutants": caught + missed + timeout + unviable,
        "start_time": "2026-10-06T00:00:00Z", "end_time": "2026-10-06T00:04:00Z",
        "cargo_mutants_version": "27.1.0", "outcomes": []
    })
    .to_string()
}

/// Run catalog with false bait: stdout promises "4 caught" and 80.00.%the task file, but
/// stdout is not the contract, numbers are taken from outcomes.json.
fn gate_for(tag: &str, crate_name: &str, json: Option<&str>, exit: i32) -> Result<Gate, GateError> {
    let dir = std::env::temp_dir().join(format!("sw-mut-{tag}-{}", std::process::id()));
    let artifact = dir.join(ARTIFACT);
    fs::create_dir_all(artifact.parent().expect("The artifact has a directory"))
        .expect("The directory exists");
    let decoy = "5 mutants tested: 4 caught\ntest result: ok. 80.00%\n";
    fs::write(dir.join("stdout.txt"), decoy).expect("Standard output is written");
    if let Some(json) = json {
        fs::write(&artifact, json).expect("The artifact is written");
    }
    let run = Run {
        outcomes: &dir,
        tool_exit: exit,
    };
    gate(&run, crate_name, REQUIRED_THRESHOLD)
}

/// Gate on critical build, return code 2 (FoundProblems).
fn scored(
    tag: &str,
    caught: u64,
    missed: u64,
    timeout: u64,
    unviable: u64,
) -> Result<Gate, GateError> {
    gate_for(
        tag,
        TASK,
        Some(&outcome_json(caught, missed, timeout, unviable)),
        2,
    )
}

/// Artificially low assessment leads to failure with names of Kreit, threshold, and
/// Achieved value; numbers - measured packet at HEAD 6ca1934.
#[test]
fn clause_1_low_score_fails_with_crate_threshold_and_reached() {
    let g = scored("c1", 133, 81, 54, 19).expect("gate worked");
    assert_eq!((g.decision, g.hundredths), (Decision::Fail, Some(4963)));
    let m = &g.message;
    assert!(
        ["stellwerk-task", "75.00%", "49.63%"]
            .iter()
            .all(|n| m.contains(n)),
        "{m}"
    );
}

/// clauses 2, 3, 6: score as integers with rounding; column — (caught, missed, timeout,
/// unviable) → (inefficient, solution).
#[test]
fn score_is_rounded_integer_timeout_is_not_caught_unviable_excluded() {
    let cases = [
        ((3, 1, 0, 0), Some(7500), Decision::Pass), // clause 2: exactly threshold
        ((4, 1, 0, 500), Some(8000), Decision::Pass), // clause 6: unviable outside the denominator
        ((1, 0, 1, 0), Some(5000), Decision::Fail), // clause 3: timeout not caught
        ((0, 0, 1, 0), Some(0), Decision::Fail),    // clause 3: one timeout — not N/A
        ((79, 1, 0, 0), Some(9875), Decision::Pass), // rounding, not reduction
    ];
    for ((c, m, t, u), want, d) in cases {
        let g = scored("t", c, m, t, u).expect("gate worked");
        assert_eq!((g.hundredths, g.decision), (want, d), "{c}/{m}/{t}/{u}");
    }
}

/// clause 10:
/// unviable percentage — observed metric across the run, not just survivors;
/// denominator — `total`, and integer rounding. Column — (caught, missed, timeout, unviable) → hundredths.
#[test]
fn unviable_share_is_measured_over_total() {
    let cases = [
        ((5, 0, 0, 0), Some(0)),        // no unviable → 0.00%
        ((0, 0, 0, 7), Some(10_000)),   // All unviable → 100.00%
        ((5, 0, 0, 1), Some(1667)),     // rounding, not reduction
        ((234, 14, 0, 21), Some(781)),  // Measurement gate: 21/269 = 7.81%
        ((309, 40, 3, 42), Some(1066)), // Measurement task: 42/394 = 10.66%
    ];
    for ((c, m, t, u), want) in cases {
        let g = scored("us", c, m, t, u).expect("gate worked");
        assert_eq!(g.unviable_share, want, "{c}/{m}/{t}/{u}");
    }
}

/// Clause 11: The total is N/A, not 0, not 100.% and not 100% — There are no measurements.
#[test]
fn unviable_share_zero_total_is_na() {
    let g = scored("us0", 0, 0, 0, 0).expect("gate worked");
    assert_eq!(g.unviable_share, None);
}

/// Clause 12: The unviable percentage is printed alongside the raw count, but the verdict does not move:
/// 40 missed and 10.66% Unviable at 87.78% Passes.
#[test]
fn unviable_share_is_printed_but_verdict_untouched() {
    let g = scored("usv", 309, 40, 3, 42).expect("gate worked");
    assert_eq!((g.hundredths, g.decision), (Some(8778), Decision::Pass));
    assert_eq!(g.unviable_share, Some(1066));
    assert!(
        g.message.contains("unviable 42") && g.message.contains("10.66%"),
        "{}",
        g.message
    );
}

/// Clause 5: The denominator is N/A, not 100.% and not 0% — different states
#[test]
fn clause_5_zero_denominator_is_na_not_100() {
    let g = scored("c5", 0, 0, 0, 19).expect("gate worked");
    assert_eq!((g.decision, g.hundredths), (Decision::NotApplicable, None));
    // Here, the unviable percentage is 100.00%% (19 out of 19), so absence of 100% check
    // The score of the line is not 100, but N/A.%.
    assert!(
        g.message.contains("N/A stellwerk-task: No measurements"),
        "{}",
        g.message
    );
}

/// Clause 4: A partial or incorrect run does not result in PASS.
#[test]
fn clause_4_incomplete_or_erroneous_run_never_passes() {
    let good = outcome_json(4, 1, 0, 0);
    // Broken run: The end_time is only present for a run that reaches finish(), and counters must align with total_mutants, otherwise some mutants are unattributed.
    // Incorrect format: Us<usize> cannot be negative, the version is mandatory, and garbage cannot be parsed.
    for bad in [
        good.replace("\"end_time\":\"2026-10-06T00:04:00Z\"", "\"end_time\":null"),
        good.replace("\"total_mutants\":5", "\"total_mutants\":9"),
    ] {
        assert!(
            matches!(parse_outcomes(&bad), Err(GateError::Incomplete(_))),
            "{bad}"
        );
    }
    // Incorrect format: Us<usize> cannot be negative, the version is mandatory, and garbage cannot be parsed.
    for bad in [
        good.replace("\"caught\":4", "\"caught\":-4"),
        good.replace(VERSION, ""),
        "{not json".to_owned(),
    ] {
        assert!(
            matches!(parse_outcomes(&bad), Err(GateError::Malformed(_))),
            "{bad}"
        );
    }
}

/// clause 7: The threshold is lowered below 75 and is rejected, not applied (ADR-0019).
#[test]
fn clause_7_lowering_threshold_is_rejected() {
    assert_eq!(REQUIRED_THRESHOLD, 75);
    assert!(threshold(75).is_ok() && threshold(74).is_err() && threshold(0).is_err());
    // The contract threshold is checked before reading the artifact: 74 is rejected even when the file is absent.
    let run = Run {
        outcomes: &std::env::temp_dir(),
        tool_exit: 2,
    };
    assert!(matches!(gate(&run, TASK, 74), Err(GateError::Malformed(_))));
    assert!(matches!(gate(&run, TASK, 40), Err(GateError::Malformed(_))));
}

/// clause 8: The receipt is read from outcomes.json, not from stdout — stdout is not the contract.
#[test]
fn clause_8_score_comes_from_outcomes_json_not_stdout() {
    let g = scored("c8", 2, 1, 0, 0).expect("gate worked");
    assert_eq!((g.decision, g.hundredths), (Decision::Fail, Some(6667)));
    assert!(
        g.message.contains("66.67%") && g.message.contains("caught 2"),
        "{}",
        g.message
    );
    assert!(
        !g.message.contains("4 caught"),
        "snippet from stdout should not be considered"
    );
    assert!(matches!(
        gate_for("c8-bare", TASK, None, 0),
        Err(GateError::NoArtifact(_))
    ));
}

/// clause 9: The return code from cargo-mutants on its own is not a sign of passage; 4/1 is above.
/// The threshold at which the tool would return FoundProblems(2).
#[test]
fn clause_9_tool_exit_code_is_not_the_pass_signal() {
    let verdicts = |tag: &str, c: u64, m: u64, t: u64, u: u64| -> Vec<Decision> {
        [0, 2, 3, 4, 70]
            .iter()
            .map(|e| {
                gate_for(tag, TASK, Some(&outcome_json(c, m, t, u)), *e)
                    .expect("passed")
                    .decision
            })
            .collect()
    };
    assert_eq!(verdicts("c9", 4, 1, 0, 0), vec![Decision::Pass; 5]);
    assert_eq!(verdicts("c9-low", 133, 81, 54, 19), vec![Decision::Fail; 5]);
}

/// forbidden: The check does not run on a non-critical build even with perfect measurement.
#[test]
fn gate_refuses_non_critical_crate() {
    let perfect = gate_for(
        "crit",
        "stellwerk-store",
        Some(&outcome_json(10, 0, 0, 0)),
        0,
    );
    assert_eq!(
        perfect,
        Err(GateError::NotCritical("stellwerk-store".to_owned()))
    );
    let ok = |name: &str| gate_for("crit", name, Some(&outcome_json(10, 0, 0, 0)), 0).is_ok();
    assert!(ok("stellwerk-gateway") && ok(TASK));
}
