use stellwerk_core::contract::DataClass;
use stellwerk_task::taskfile::{TaskFile, TaskFileError};

// ═══════════════════════════════════════════════════════════════════════════
// FIXTURE: valid TOML with complete set of fields
// ═══════════════════════════════════════════════════════════════════════════

const FIXTURE_VALID: &str = r#"[task]
id = "task-001"
goal = "Add unit tests for TaskLimits"
workspace_ref = "ws-main"
model_ref = "binding-01"
packet = "packet-01"
profile = "pi"
evidence_policy = "ToolAttestation"

[task.limits]
max_files = 10
max_diff_lines = 200
timeout_seconds = 300
max_retries = 3
context_budget_tokens = 8192
data_class = "internal"
"#;

// ═══════════════════════════════════════════════════════════════════════════
// FIXTURE: unknown key → should be Err (deny_unknown_fields)
// ═══════════════════════════════════════════════════════════════════════════

const FIXTURE_UNKNOWN_KEY: &str = r#"[task]
id = "task-002"
goal = "unknown key test"
workspace_ref = "ws-main"
model_ref = "binding-01"
packet = "packet-02"
bogus_field = "should fail"
"#;

// ═══════════════════════════════════════════════════════════════════════════
// FIXTURE: negative max_files (u32 does not parse as negative)
// ═══════════════════════════════════════════════════════════════════════════

const FIXTURE_NEGATIVE_LIMITS: &str = r#"[task]
id = "task-003"
goal = "negative limits"
workspace_ref = "ws-main"
model_ref = "binding-01"
packet = "packet-03"

[task.limits]
max_files = -1
max_diff_lines = 200
timeout_seconds = 300
max_retries = 3
context_budget_tokens = 8192
data_class = "internal"

task.evidence_policy = "ToolAttestation"
"#;

// ═══════════════════════════════════════════════════════════════════════════
// FIXTURE: profile named, but not allowed → value read and rejected
// ═══════════════════════════════════════════════════════════════════════════

const FIXTURE_WRONG_PROFILE: &str = r#"[task]
id = "task-004"
goal = "wrong profile test"
workspace_ref = "ws-main"
model_ref = "binding-01"
packet = "packet-04"
profile = "opencode"
evidence_policy = "ToolAttestation"

[task.limits]
max_files = 10
max_diff_lines = 200
timeout_seconds = 300
max_retries = 3
context_budget_tokens = 8192
data_class = "internal"
"#;

// ═══════════════════════════════════════════════════════════════════════════
// FIXTURE: profile not named at all → absence of data, not value
// ═══════════════════════════════════════════════════════════════════════════

const FIXTURE_MISSING_PROFILE: &str = r#"[task]
id = "task-005"
goal = "missing profile test"
workspace_ref = "ws-main"
model_ref = "binding-01"
packet = "packet-05"
evidence_policy = "ToolAttestation"

[task.limits]
max_files = 10
max_diff_lines = 200
timeout_seconds = 300
max_retries = 3
context_budget_tokens = 8192
data_class = "internal"
"#;

// ═══════════════════════════════════════════════════════════════════════════
// Tests
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn test_taskfile_from_toml_parses_valid_fixture() {
    let result = TaskFile::from_toml_str(FIXTURE_VALID);
    // RED: stub always returns Err — test must fail here.
    let task_file = result.expect("from_toml_str should succeed for valid TOML");

    assert_eq!(task_file.spec.id, "task-001");
    assert_eq!(task_file.spec.goal, "Add unit tests for TaskLimits");
    assert_eq!(task_file.spec.workspace_ref, "ws-main");
    assert_eq!(task_file.spec.model_ref, "binding-01");
    assert_eq!(task_file.spec.packet, "packet-01");
    assert_eq!(task_file.spec.limits.max_files, 10);
    assert_eq!(task_file.spec.limits.max_diff_lines, 200);
    assert_eq!(task_file.spec.limits.timeout_seconds, 300);
    assert_eq!(task_file.spec.limits.max_retries, 3);
    assert_eq!(task_file.spec.limits.context_budget_tokens, 8192);
    assert_eq!(task_file.spec.limits.data_class, DataClass::Internal);
    assert_eq!(task_file.spec.evidence_policy, "ToolAttestation");
}

#[test]
fn test_taskfile_from_toml_rejects_unknown_key() {
    let result = TaskFile::from_toml_str(FIXTURE_UNKNOWN_KEY);
    // RED: stub always returns Err — test must fail here.
    assert!(result.is_err(), "unknown key should cause an error");
}

#[test]
fn test_taskfile_from_toml_rejects_negative_limits() {
    let result = TaskFile::from_toml_str(FIXTURE_NEGATIVE_LIMITS);
    // RED: stub always returns Err — test must fail here.
    assert!(result.is_err(), "negative max_files should cause an error");
}

/// `profile` It must be named explicitly and can only `pi`There are three outcomes
/// distinguished by type: `Ok` For `pi`, `UnknownProfile` for the named and known
/// value, `MissingProfile` for the absence of a field. Absence is not read as
/// `pi`: `MissingProfile` a separate variant, but not as default consent.
#[test]
fn profile_must_be_explicit_pi() {
    // Given/When: the profile is named and permission is granted.
    let accepted =
        TaskFile::from_toml_str(FIXTURE_VALID).expect("profile = \"pi\" Obligatory to accept");
    // Then: the value is saved as named, without substitution.
    assert_eq!(accepted.spec.profile.as_deref(), Some("pi"));

    // When: the profile is named, but the engine is not granted permission.
    let wrong = TaskFile::from_toml_str(FIXTURE_WRONG_PROFILE)
        .expect_err("profile = \"opencode\" Obligatory to be rejected");
    // Then: the rejected request is due to an incorrect value, with a list of allowed.
    let TaskFileError::UnknownProfile { profile, known } = wrong else {
        panic!("Expected UnknownProfile, received {wrong:?}");
    };
    assert_eq!(profile, "opencode");
    assert_eq!(known, vec!["pi".to_owned()]);

    // When: fields `profile` are not present.
    let missing = TaskFile::from_toml_str(FIXTURE_MISSING_PROFILE)
        .expect_err("Absence of profile is obligatory to be rejected");
    // Then: another rejected request — absence, not an incorrect value.
    assert!(
        matches!(missing, TaskFileError::MissingProfile),
        "Expected MissingProfile, received {missing:?}"
    );
}

#[test]
fn test_taskfile_into_spec_converts_id_and_goal() {
    let result = TaskFile::from_toml_str(FIXTURE_VALID);
    // RED: stub always returns Err — test must fail here.
    let task_file = result.expect("from_toml_str should succeed for valid TOML");

    let spec = task_file.into_spec().expect("into_spec should succeed");

    assert_eq!(spec.id, "task-001");
    assert_eq!(spec.goal, "Add unit tests for TaskLimits");
}

// ═══════════════════════════════════════════════════════════════════════════
// resolve(program): access is granted through execution::resolve
// ═══════════════════════════════════════════════════════════════════════════

/// `resolve(program)` — the only entry point: the profile goes into
/// `execution::resolve`, and the program returns as it was called.
#[test]
fn resolve_returns_the_named_program_and_the_profile_engine() {
    let task_file = TaskFile::from_toml_str(FIXTURE_VALID).expect("Valid TOML");
    let resolved = task_file
        .resolve("/opt/pi/bin/pi")
        .expect("profile = \"pi\" Must be allowed");
    assert_eq!(resolved.program(), "/opt/pi/bin/pi");
    assert_eq!(resolved.engine(), "pi");
}

/// An empty and whitespace program — `EmptyProgram`: the profile is named, but there is nothing to run.
/// This is a separate state, not `MissingProfile` and not substitution.
#[test]
fn resolve_refuses_a_blank_program_as_empty_program() {
    let task_file = TaskFile::from_toml_str(FIXTURE_VALID).expect("Valid TOML");
    for blank in ["", "   "] {
        let refusal = task_file
            .resolve(blank)
            .expect_err("Empty program must be rejected");
        assert!(
            matches!(refusal, TaskFileError::EmptyProgram),
            "program {blank:?} — EmptyProgram, received {refusal:?}"
        );
    }
}

/// Profile and incorrect name remain distinguishable at input.
/// `resolve(program)`: `MissingProfile` Not readable as. `UnknownProfile`.
#[test]
fn resolve_keeps_missing_and_unknown_profile_distinct() {
    // `from_toml_str` is not suitable here: it validates and falls on the profile itself.
    // Therefore, TOML is parsed directly to check `resolve`.
    let missing: TaskFile = toml::from_str(FIXTURE_MISSING_PROFILE).expect("TOML is parsed");
    let missing_refusal = missing
        .resolve("/opt/pi/bin/pi")
        .expect_err("Absence of profile is obligatory to be rejected");
    assert!(
        matches!(missing_refusal, TaskFileError::MissingProfile),
        "Expected MissingProfile, received {missing_refusal:?}"
    );

    let unknown: TaskFile = toml::from_str(FIXTURE_WRONG_PROFILE).expect("TOML is parsed");
    let unknown_refusal = unknown
        .resolve("/opt/pi/bin/pi")
        .expect_err("profile = \"opencode\" Obligatory to be rejected");
    let TaskFileError::UnknownProfile { profile, known } = unknown_refusal else {
        panic!("Expected UnknownProfile, received {unknown_refusal:?}");
    };
    assert_eq!(profile, "opencode");
    assert_eq!(known, vec!["pi".to_owned()]);
}
