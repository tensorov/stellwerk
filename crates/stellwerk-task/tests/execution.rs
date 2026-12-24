//! Specification N1-02: `ExecutionSpec`Registry of profiles and denial before start.
//!
//! Five classes of adversarial are checked:
//! 1. `malformed_input` Lack of specification, empty program, and unknown engine.
//!    Each class gives its own refusal, not a single common one.
//! 2. `missing_data_is_a_state` "Not configured", "configured with empty program", and
//!    "configured and authorized" — three distinct outcomes.
//! 3. `stale_state` The selected profile is captured upon authorization and does not get counted.
//!    Reading.
//! 4. `dirty_worktree` — checked externally. `git status` (not here).
//! 5. `misleading_success_output` — registry, where nothing is, denies everything.
//!
//! Plus evidence "from start to finish": a program that would leave a file marker
//! at startup, never running.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use stellwerk_task::execution::{
    resolve, EngineProfile, EngineRegistry, ExecutionRefusal, ExecutionSpec, RunExecution, REGISTRY,
};

/// Two registries under one engine, but with different arguments: they check that the profile is captured, not that it has been read from the current registry.
/// — 1. malformed_input: three reasons, three own refusals ──────────────────────────
const PROFILES_A: &[EngineProfile] = &[EngineProfile::new("pi", &["--from-a"])];
const PROFILES_B: &[EngineProfile] = &[EngineProfile::new("pi", &["--from-b"])];

fn spec(program: &str, engine: &str) -> ExecutionSpec {
    ExecutionSpec {
        program: program.to_owned(),
        engine: engine.to_owned(),
    }
}

fn unique(prefix: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("After the era")
        .as_nanos();
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("stellwerk-n1-02-{prefix}-{nanos}-{n}"))
}

// — 2. missing_data_is_a_state: three distinguishable outcomes ─────────────────────────────────

#[test]
fn an_absent_spec_is_refused_and_named_as_absent() {
    let refusal = resolve(None, &REGISTRY).expect_err("there is no specification — refusal");
    assert!(matches!(refusal, ExecutionRefusal::Absent), "{refusal:?}");
    assert_ne!(refusal, ExecutionRefusal::EmptyProgram);
}

#[test]
fn a_blank_program_is_its_own_refusal_not_an_absent_spec() {
    for blank in ["", "   ", "\t"] {
        let refusal =
            resolve(Some(&spec(blank, "pi")), &REGISTRY).expect_err("empty program — refusal");
        assert!(
            matches!(refusal, ExecutionRefusal::EmptyProgram),
            "program {blank:?} — empty, not {refusal:?}"
        );
        assert_ne!(refusal, ExecutionRefusal::Absent);
    }
}

#[test]
fn an_unknown_engine_is_refused_with_its_own_name() {
    let refusal = resolve(
        Some(&spec("/bin/true", "definitely-not-registered")),
        &REGISTRY,
    )
    .expect_err("engine outside the registry — refusal");
    match refusal {
        ExecutionRefusal::UnknownProfile { engine, known } => {
            assert_eq!(engine, "definitely-not-registered", "The culprit is named");
            assert!(
                known.contains(&"pi".to_owned()),
                "The refusal calls that it was granted: {known:?}"
            );
        }
        other => panic!("An unknown engine is its refusal, not {other:?}"),
    }
}

// — 3. two outcomes are not equal: "no data" does not yield "empty" and vice versa.

#[test]
fn absent_blank_and_allowed_are_three_distinct_outcomes() {
    let absent = resolve(None, &REGISTRY);
    let blank = resolve(Some(&spec("", "pi")), &REGISTRY);
    let allowed = resolve(Some(&spec("/bin/true", "pi")), &REGISTRY);

    assert!(matches!(absent, Err(ExecutionRefusal::Absent)));
    assert!(matches!(blank, Err(ExecutionRefusal::EmptyProgram)));
    assert!(
        allowed.is_ok(),
        "A granted engine is obliged to grant itself"
    );

    // — 4. "No specifications" and "specifications are present, but empty" are not the same state.
    assert_ne!(absent, blank);
    assert_ne!(absent, allowed);
    assert_ne!(blank, allowed);
}

#[test]
fn absent_and_blank_differ_even_though_program_is_missing_in_both_eyes() {
    // — 5. "No specifications" and "specifications are present, but empty" are not the same state.
    let absent = resolve(None, &REGISTRY);
    let blank = resolve(Some(&spec(" \n ", "pi")), &REGISTRY);
    assert!(!matches!(absent, Err(ExecutionRefusal::EmptyProgram)));
    assert!(!matches!(blank, Err(ExecutionRefusal::Absent)));
}

// End-to-end acceptance: profile captured, not recalculated on read.

#[test]
fn the_selected_profile_is_captured_and_not_recomputed_on_read() {
    let earlier = EngineRegistry::of(PROFILES_A);
    let first = resolve(Some(&spec("/bin/true", "pi")), &earlier).expect("pi is granted");
    let entry = first.run_entry();
    assert_eq!(entry.args, ["--from-a"], "A profile-A photo was taken");

    // Registry, acting later, gives a different profile...
    let later = EngineRegistry::of(PROFILES_B);
    let second = resolve(Some(&spec("/bin/true", "pi")), &later).expect("pi is granted and there");
    assert_eq!(second.profile().args(), ["--from-b"]);

    // ...but already calculated choice is not recalculated by it.
    assert_eq!(first.profile().args(), ["--from-a"]);
    assert_eq!(first.run_entry(), entry);
    assert_eq!(
        entry,
        RunExecution {
            program: "/bin/true".to_owned(),
            engine: "pi".to_owned(),
            args: vec!["--from-a".to_owned()],
        }
    );
}

#[test]
fn a_resolved_profile_carries_program_engine_and_arguments() {
    let resolved = resolve(
        Some(&spec("/bin/true", "pi")),
        &EngineRegistry::of(PROFILES_A),
    )
    .expect("pi");
    assert_eq!(resolved.program(), "/bin/true");
    assert_eq!(resolved.engine(), "pi");
    assert_eq!(resolved.spec().program, "/bin/true");
    assert_eq!(resolved.profile().args(), ["--from-a"]);
}

// 5. misleading_success_output: registry, accepting everything, is not a registry ─────────────────

#[test]
fn a_registry_that_holds_nothing_refuses_every_engine() {
    let empty = EngineRegistry::of(&[]);
    let refusal = resolve(Some(&spec("/bin/true", "pi")), &empty)
        .expect_err("An empty registry is obliged to refuse");
    match refusal {
        ExecutionRefusal::UnknownProfile { engine, known } => {
            assert_eq!(engine, "pi");
            assert!(known.is_empty(), "There was nothing to grant: {known:?}");
        }
        other => panic!("An empty registry is a refusal, not {other:?}"),
    }
}

#[test]
fn the_registry_rejects_a_profile_it_does_not_hold() {
    assert!(
        resolve(Some(&spec("/bin/true", "fixture-engine")), &REGISTRY).is_err(),
        "`fixture-engine` There is no longer in the registry and must be rejected"
    );
    let refusal = resolve(Some(&spec("/bin/true", "fixture")), &REGISTRY)
        .expect_err("The engine that doesn't exist must be rejected.");
    assert!(matches!(refusal, ExecutionRefusal::UnknownProfile { .. }));
}

#[test]
fn rejects_every_profile_except_pi() {
    assert!(
        resolve(Some(&spec("/bin/true", "pi")), &REGISTRY).is_ok(),
        "`pi` — the only approved profile."
    );
    let refusal = resolve(Some(&spec("/bin/true", "fixture-engine")), &REGISTRY)
        .expect_err("The second profile is rejected, but not alongside pi.");
    match refusal {
        ExecutionRefusal::UnknownProfile { engine, known } => {
            assert_eq!(engine, "fixture-engine", "The culprit is named");
            assert_eq!(
                known,
                vec!["pi".to_owned()],
                "The registry only holds. `pi`, and this refusal is called."
            );
        }
        other => panic!("The second profile is UnknownProfile, not. {other:?}"),
    }
}

// 5. Denial before run: no process starts ─────────────────────────────────────────────

#[test]
fn refusal_happens_before_any_process_is_created() {
    let marker = unique("marker");
    let script = unique("script").with_extension("sh");
    fs::write(&script, format!("#!/bin/sh\ntouch {}\n", marker.display())).expect("fixture.");
    let program = script.to_string_lossy().into_owned();

    // All three denial states: none should reach the program marker.
    for bad in [spec(&program, "not-registered"), spec("", "pi")] {
        let _ = resolve(Some(&bad), &REGISTRY).expect_err("Refusal before start.");
    }
    let _ = resolve(None, &REGISTRY).expect_err("Refusal before start.");

    assert!(
        !marker.exists(),
        "The program marker should not have started: {}",
        marker.display()
    );

    let _ = fs::remove_file(&script);
    let _ = fs::remove_file(&marker);
}

// 7. Missing field is not a empty value ──────────────────────────────────────────────

#[test]
fn a_missing_field_is_a_parse_error_not_an_empty_value() {
    let missing = serde_json::from_str::<ExecutionSpec>(r#"{"program":"/bin/true"}"#);
    assert!(
        missing.is_err(),
        "missing engine — absence of data, not an empty string."
    );

    let extra = serde_json::from_str::<ExecutionSpec>(
        r#"{"program":"/bin/true","engine":"pi","surprise":1}"#,
    );
    assert!(extra.is_err(), "Field is rejected.");

    let blank = serde_json::from_str::<ExecutionSpec>(r#"{"program":"","engine":"pi"}"#);
    assert!(blank.is_ok(), "Empty program is resolved — it stops.");
}
