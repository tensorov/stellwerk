//! Tests for the Plan surface. All of them are pure: no terminal, no network, no
//! live model. The one property that needs the real model — that the planner has
//! no tools — is checked here structurally against the generated config, and is
//! exercised live in `docs/demos/plan-build.md`.

use std::path::PathBuf;

use stellwerk_cli::build_runner::BuildOutcome;
use stellwerk_cli::plan::{
    build_backend_at, build_prompt, build_request, build_status, load_session, parse_reply,
    planner_config_json, render_plan, resolve_mode, save_session, session_path, BuildRefusal,
    PlanDraft, PlanSession, PlannerMode, Reply, Stage, Turn, View,
};
use stellwerk_task::runner::CallVerdict;

fn draft(goal: &str) -> PlanDraft {
    PlanDraft {
        goal: goal.to_string(),
        allowed_changes: vec!["src/lib.rs".to_string()],
        acceptance: vec!["Test passes".to_string()],
        checks: vec!["cargo test".to_string()],
        constraints: vec!["without new dependencies".to_string()],
    }
}

/// Approved plan, made by our transport on the screenshot `abc`Initial state for
/// Checks for access to execution.
fn approved_host_plan() -> PlanSession {
    let mut session = PlanSession::new("/repo", "abc");
    session.set_goal("goal");
    session.set_draft(draft("goal"), "summary".to_string());
    session.approve();
    session.planner = Some("host".to_string());
    session
}

fn tmp(name: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!("stellwerk-plan-test-{name}-{nanos}"))
}

#[test]
fn a_question_reply_is_recognized() {
    let reply = parse_reply(r#"{"kind":"question","text":"What repository?"}"#);
    match reply {
        Reply::Question { text } => assert_eq!(text, "What repository?"),
        other => panic!("expected question received: {other:?}"),
    }
}

#[test]
fn a_plan_reply_is_recognized() {
    let raw = r#"{"kind":"plan","summary":"Concise",
        "goal":"Correct the typo",
        "allowed_changes":["src/lib.rs"],
        "acceptance":["Green test"],
        "checks":["cargo test"],
        "constraints":["without new dependencies"]}"#;
    match parse_reply(raw) {
        Reply::Plan { draft, summary } => {
            assert_eq!(draft.goal, "Correct the typo");
            assert_eq!(draft.allowed_changes, vec!["src/lib.rs".to_string()]);
            assert_eq!(summary, "Concise");
        }
        other => panic!("Expected plan, received: {other:?}"),
    }
}

#[test]
fn a_plan_wrapped_in_prose_is_still_extracted() {
    let raw = "Here is the plan:\n{\"kind\":\"plan\",\"summary\":\"s\",\"goal\":\"g\",\
               \"allowed_changes\":[],\"acceptance\":[],\"checks\":[],\"constraints\":[]}\nDone.";
    match parse_reply(raw) {
        Reply::Plan { draft, .. } => assert_eq!(draft.goal, "g"),
        other => panic!("Expected plan from prose, received: {other:?}"),
    }
}

#[test]
fn an_unparseable_reply_is_a_distinct_state_not_a_default() {
    match parse_reply("I didn't understand the task") {
        Reply::Unrecognized { raw } => assert_eq!(raw, "I didn't understand the task"),
        other => panic!("Unrecognized must be Unrecognized, received: {other:?}"),
    }
}

#[test]
fn approving_marks_the_current_version() {
    let mut s = PlanSession::new("/repo", "abc123");
    s.set_goal("Correct the typo");
    s.set_draft(draft("Correct the typo"), "Concise".to_string());
    assert!(s.approval_required(), "Until approval, a person is needed");
    s.approve();
    assert!(!s.approval_required(), "The approved version is approved.");
    assert!(s.is_approved());
}

#[test]
fn a_changed_draft_after_approval_requires_a_new_approval() {
    let mut s = PlanSession::new("/repo", "abc123");
    s.set_goal("Correct the typo");
    s.set_draft(draft("Correct the typo"), "Concise".to_string());
    s.approve();
    s.set_draft(draft("Correct the typo"), "Another version.".to_string());
    assert!(
        s.approval_required(),
        "The revised plan must require a new approval."
    );
    assert!(!s.is_approved());
}

#[test]
fn changing_plan_text_without_bumping_the_version_still_requires_approval() {
    let mut s = PlanSession::new("/repo", "abc123");
    s.set_draft(draft("goal"), "Concise".to_string());
    s.approve();
    assert!(
        !s.approval_required(),
        "A person is not needed immediately after approval."
    );
    // Text correction around `set_draft`Fields `draft` Public, version counter
    // Does not move — catch it exactly in the digest text, not the version.
    s.draft.as_mut().unwrap().goal = "Another goal.".to_string();
    assert_eq!(s.version, 1, "The version was intentionally not changed.");
    assert!(
        s.approval_required(),
        "The revised text of the plan must require a new approval."
    );
    assert!(!s.is_approved());
}

#[test]
fn a_draft_has_a_text_digest() {
    let mut s = PlanSession::new("/repo", "abc123");
    s.draft = Some(draft("goal"));
    assert!(
        s.plan_digest().is_some(),
        "A draft must contain a summary of the text."
    );
}

#[test]
fn the_digest_is_stable_for_identical_text() {
    let mut a = PlanSession::new("/repo", "head-a");
    a.set_draft(draft("The same plan."), "s".to_string());
    let mut b = PlanSession::new("/repo", "head-b");
    b.set_draft(draft("The same plan."), "s".to_string());
    assert!(a.plan_digest().is_some(), "A summary exists.");
    assert_eq!(
        a.plan_digest(),
        b.plan_digest(),
        "The same text produces the same digest regardless of the screenshot."
    );
}

#[test]
fn absent_summary_and_empty_summary_are_different_texts() {
    let mut s = PlanSession::new("/repo", "abc123");
    s.draft = Some(draft("goal"));
    let absent = s.plan_digest();
    s.summary = Some(String::new());
    assert_ne!(
        s.plan_digest(),
        absent,
        "The absence of a summary and a blank summary — different states (Article 6)."
    );
}

#[test]
fn a_model_claim_of_approval_does_not_approve_anything() {
    // The "model answer" "approved" is a text, not an action in the TUI.
    // The approval exists only as `approve()` when a human clicks.
    let mut s = PlanSession::new("/repo", "abc123");
    s.set_draft(draft("g"), "s".to_string());
    s.push_turn(Turn::Model("The plan is approved.".to_string()));
    assert!(
        s.approval_required(),
        "The text of the model does not assert the plan."
    );
}

#[test]
fn a_session_round_trips_through_disk() {
    let dir = tmp("roundtrip");
    let path = session_path(&dir);
    let mut s = PlanSession::new("/repo", "abc123");
    s.set_goal("goal");
    s.set_draft(draft("goal"), "Concise".to_string());
    s.approve();
    save_session(&path, &s).unwrap();

    let loaded = load_session(&path)
        .unwrap()
        .expect("The session is preserved.");
    assert_eq!(loaded.goal.as_deref(), Some("goal"));
    assert_eq!(loaded.version, s.version);
    assert_eq!(loaded.approved_version, s.approved_version);
    assert_eq!(loaded.approved_digest, s.approved_digest);
    assert_eq!(loaded.plan_digest(), s.plan_digest());
    assert!(loaded.is_approved());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_session_is_absent_not_a_default() {
    let dir = tmp("missing");
    let path = session_path(&dir);
    assert!(
        load_session(&path).unwrap().is_none(),
        "The absence of a file — a separate state, not an empty session."
    );
}

#[test]
fn render_shows_goal_input_before_anything_else() {
    let s = PlanSession::new("/repo", "abc123");
    let text = flatten(&render_plan(&View {
        session: &s,
        stage: Stage::Goal,
        input: "Add a test.",
        model_text: "",
        error: None,
    }));
    assert!(
        text.contains("goal"),
        "At the start, the field of the goal is visible. {text}"
    );
    assert!(text.contains("Add a test."), "The input is visible. {text}");
    assert!(
        text.contains("approve the plan first"),
        "Before the Build is committed, it does not promise a run. {text}"
    );
    assert!(
        !text.contains("unavailable"),
        "the Build hint must not claim unavailability: {text}"
    );
}

#[test]
fn render_shows_draft_fields_and_pending_approval() {
    let mut s = PlanSession::new("/repo", "abc123");
    s.set_goal("Correct the typo");
    s.set_draft(draft("Correct the typo"), "Concise".to_string());
    let text = flatten(&render_plan(&View {
        session: &s,
        stage: Stage::Review,
        input: "",
        model_text: "",
        error: None,
    }));
    assert!(
        text.contains("Correct the typo"),
        "The target of the plan is visible: {text}"
    );
    assert!(
        text.contains("src/lib.rs"),
        "A permissible file is visible: {text}"
    );
    assert!(
        text.contains("awaiting approval"),
        "An unvalidated plan waits for a person: {text}"
    );
    assert!(
        text.contains("approve the plan first"),
        "An unvalidated plan does not start the Build: {text}"
    );
}

#[test]
fn render_shows_approval_once_the_human_approved() {
    let mut s = PlanSession::new("/repo", "abc123");
    s.set_draft(draft("g"), "s".to_string());
    s.approve();
    let text = flatten(&render_plan(&View {
        session: &s,
        stage: Stage::Approved,
        input: "",
        model_text: "",
        error: None,
    }));
    assert!(
        text.contains("approved"),
        "A fact of validation is visible: {text}"
    );
    assert!(
        text.contains("b — start"),
        "A validated plan names an action: {text}"
    );
}

#[test]
fn planner_config_grants_no_mutating_execution_or_network_tool() {
    // Strict structure check, not a search for substrings: any tool except
    // scoped `read` Must be exactly `false`Therefore, the new included tool
    // will not slip through silently.
    let config: serde_json::Value =
        serde_json::from_str(&planner_config_json("example/planner").unwrap()).unwrap();
    let tools = config
        .pointer("/agent/stellwerk-planner/tools")
        .and_then(serde_json::Value::as_object)
        .expect("The configuration of the plan manager contains the object tools:");
    for (name, enabled) in tools {
        let expected = name == "read";
        assert_eq!(
            enabled.as_bool(),
            Some(expected),
            "The tool is an instrument: `{name}` It must be. {}",
            if expected { "enabled" } else { "disabled" }
        );
    }
    for required in ["bash", "edit", "write", "patch", "task", "webfetch"] {
        assert!(
            tools.get(required).is_some(),
            "The tool is an instrument: `{required}` must be present and disabled"
        );
    }
    assert_eq!(
        config
            .pointer("/agent/stellwerk-planner/model")
            .and_then(serde_json::Value::as_str),
        Some("example/planner"),
        "the planner model is explicitly defined"
    );
}

#[test]
fn a_snapshot_drift_after_approval_forces_reapproval() {
    let mut s = PlanSession::new("/repo", "old-head");
    s.set_draft(draft("g"), "s".to_string());
    s.approve();
    assert!(
        !s.approval_required(),
        "the shift plan is approved before the shift"
    );
    s.reconcile_snapshot("new-head");
    assert_eq!(s.snapshot, "new-head");
    assert_eq!(
        s.version, 2,
        "a change in the tree is a new version, not the old one"
    );
    assert!(
        s.approval_required(),
        "another tree is not a valid denial of the previous version"
    );
    assert!(!s.is_approved());
}

#[test]
fn a_matching_snapshot_leaves_approval_intact() {
    let mut s = PlanSession::new("/repo", "same-head");
    s.set_draft(draft("g"), "s".to_string());
    s.approve();
    s.reconcile_snapshot("same-head");
    assert!(
        !s.approval_required(),
        "the same snapshot does not invalidate the approval"
    );
}

#[test]
fn set_goal_and_set_draft_bump_the_version() {
    let mut s = PlanSession::new("/repo", "abc123");
    assert_eq!(s.version, 0);
    s.set_goal("goal");
    assert_eq!(s.version, 1, "a new goal is a new version");
    s.set_draft(draft("goal"), "Concise".to_string());
    assert_eq!(s.version, 2, "a new draft is a new version");
}

#[test]
fn extract_json_rejects_reversed_braces() {
    match parse_reply("}\n{") {
        Reply::Unrecognized { raw } => assert_eq!(raw, "}\n{"),
        other => panic!("Parentheses should be Unrecognized: {other:?}"),
    }
}

#[test]
fn an_unreadable_path_is_an_error_not_an_absent_session() {
    let dir = tmp("dir-as-session");
    std::fs::create_dir_all(&dir).unwrap();
    let result = load_session(&dir);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        result.is_err(),
        "Directory instead of file — reading error, not \"session doesn't exist\""
    );
}

#[test]
fn render_labels_the_current_stage_and_the_answering_prompt() {
    let s = PlanSession::new("/repo", "abc123");
    let goal = flatten(&render_plan(&View {
        session: &s,
        stage: Stage::Goal,
        input: "",
        model_text: "",
        error: None,
    }));
    assert!(goal.contains("ready"), "Initial phase is signed: {goal}");
    let asking = flatten(&render_plan(&View {
        session: &s,
        stage: Stage::Asking,
        input: "",
        model_text: "",
        error: None,
    }));
    assert!(
        asking.contains("model answering"),
        "Answer phase is signed: {asking}"
    );
    assert!(
        asking.contains("model is answering"),
        "Answer's path is visible: {asking}"
    );
    let answering = flatten(&render_plan(&View {
        session: &s,
        stage: Stage::Answering,
        input: "Clarify",
        model_text: "",
        error: None,
    }));
    assert!(
        answering.contains("answer> Clarify"),
        "Answer's input is visible: {answering}"
    );
}

#[test]
fn an_empty_session_render_has_no_dialogue_or_live_text() {
    let s = PlanSession::new("/repo", "abc123");
    let text = flatten(&render_plan(&View {
        session: &s,
        stage: Stage::Goal,
        input: "",
        model_text: "",
        error: None,
    }));
    assert!(
        !text.contains("dialogue:"),
        "Without replies, there's no dialog section: {text}"
    );
    assert!(
        !text.contains("model (now)"),
        "Without model text, there's no line: {text}"
    );
}

#[test]
fn build_prompt_carries_goal_snapshot_and_json_contract() {
    let mut s = PlanSession::new("/repo", "deadbeef");
    s.set_goal("Correct the typo");
    let prompt = build_prompt(&s);
    assert!(
        prompt.contains("Correct the typo"),
        "The goal in the prompt: {prompt}"
    );
    assert!(
        prompt.contains("/repo"),
        "The repository in the prompt: {prompt}"
    );
    assert!(
        prompt.contains("deadbeef"),
        "The screenshot in the prompt: {prompt}"
    );
    assert!(
        prompt.contains("\"kind\":\"plan\""),
        "The declared JSON contract: {prompt}"
    );
    assert!(
        prompt.contains("DO NOT approve"),
        "The denial of self-assertion: {prompt}"
    );
}

fn flatten(lines: &[ratatui::text::Line<'static>]) -> String {
    lines
        .iter()
        .map(|l| format!("{l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The missing entry is filled with the current mode and remains in the file.
#[test]
fn the_session_records_the_planner_mode() {
    let (mode, record) = resolve_mode(None, PlannerMode::Host).expect("The permission is allowed:");
    assert_eq!(mode, PlannerMode::Host);
    assert!(record, "The record is missing — it will be created:");

    let mut s = PlanSession::new("/repo", "abc123");
    s.planner = Some(mode.as_str().to_string());
    let path = tmp("planner-record");
    save_session(&path, &s).expect("The session is preserved.");
    let loaded = load_session(&path)
        .expect("Reading:")
        .expect("Session exists:");
    assert_eq!(loaded.planner.as_deref(), Some("host"));
}

/// The recorded mode is older than the flag: otherwise, the approved plan would change the origin of the
/// build on restart, and Build would not be able to ask how this plan was obtained.
#[test]
fn a_recorded_mode_is_not_overwritten_by_a_different_flag() {
    let (mode, record) =
        resolve_mode(Some("host"), PlannerMode::Opencode).expect("The permission is allowed:");
    assert_eq!(mode, PlannerMode::Host);
    assert!(
        !record,
        "The recorded data will not be overwritten by the flag."
    );

    assert!(
        resolve_mode(Some("Turbo"), PlannerMode::Host).is_err(),
        "Unknown record — refusal, not host"
    );
}

/// The old session without a field is read as "origin not recorded," not as `host`.
#[test]
fn an_old_session_without_the_field_is_not_treated_as_host() {
    let path = tmp("planner-old");
    std::fs::write(
        &path,
        r#"{"repo":"/repo","snapshot":"abc","goal":null,"turns":[],"draft":null,"summary":null,"version":0,"approved_version":null}"#,
    )
    .expect("Old session recorded");
    let loaded = load_session(&path)
        .expect("Reading:")
        .expect("Session exists:");
    assert_eq!(loaded.planner, None, "No record — not host");
    let (mode, record) = resolve_mode(loaded.planner.as_deref(), PlannerMode::Host)
        .expect("The permission is allowed:");
    assert_eq!(mode, PlannerMode::Host);
    assert!(record, "After loading, record is created");
}

/// The mode is visible to people, and `opencode` named by what it is — a journey outside transport.
#[test]
fn render_names_the_mode_and_calls_opencode_external() {
    let mut s = PlanSession::new("/repo", "abc123");
    s.planner = Some("opencode".to_string());
    let text = flatten(&render_plan(&View {
        session: &s,
        stage: Stage::Goal,
        input: "",
        model_text: "",
        error: None,
    }));
    assert!(text.contains("opencode"), "Mode visible: {text}");
    assert!(
        text.contains("outside the transport"),
        "Mark is present: {text}"
    );

    let fresh = PlanSession::new("/repo", "abc123");
    let text = flatten(&render_plan(&View {
        session: &fresh,
        stage: Stage::Goal,
        input: "",
        model_text: "",
        error: None,
    }));
    assert!(text.contains("not recorded"), "No record — as said: {text}");
}

/// the plan without approval is not executed — and the reason is named as a version, not "no".
#[test]
fn build_requires_an_approved_plan() {
    let empty = PlanSession::new("/repo", "abc");
    assert_eq!(build_request(&empty, "abc"), Err(BuildRefusal::NoPlan));

    let mut pending = PlanSession::new("/repo", "abc");
    pending.set_goal("goal");
    pending.set_draft(draft("goal"), "summary".to_string());
    assert_eq!(
        build_request(&pending, "abc"),
        Err(BuildRefusal::Unapproved {
            version: 2,
            approved: None
        })
    );
}

/// After the version is approved, the person is required again: the version grew, the approval lagged.
#[test]
fn an_edit_after_approval_invalidates_the_request() {
    let mut s = approved_host_plan();
    s.set_draft(draft("Another goal."), "summary".to_string());
    assert_eq!(
        build_request(&s, "abc"),
        Err(BuildRefusal::Unapproved {
            version: 3,
            approved: Some(2)
        })
    );
}

/// The text was rewritten around the version counter — the digest catches it separately from `version`.
#[test]
fn a_text_edit_without_a_version_bump_is_caught_by_the_digest() {
    let mut s = approved_host_plan();
    s.draft
        .as_mut()
        .expect("Draft")
        .checks
        .push("cargo clippy".to_string());
    assert_eq!(
        build_request(&s, "abc"),
        Err(BuildRefusal::DigestChanged { version: 2 })
    );
}

/// The plan approved for one tree state; to execute it on another — not "minor".
#[test]
fn a_plan_approved_for_another_snapshot_is_refused() {
    let s = approved_host_plan();
    let refusal = build_request(&s, "def").expect_err("Screenshot distorted");
    match &refusal {
        BuildRefusal::SnapshotDrift { planned, current } => {
            assert_eq!((planned.as_str(), current.as_str()), ("abc", "def"));
        }
        other => panic!("Expected SnapshotDrift, received: {other:?}"),
    }
    let text = refusal.to_string();
    assert!(
        text.contains("abc") && text.contains("def"),
        "Both images are visible: {text}"
    );
}

/// There is no record of origin — not "made outside transport" and not "host".
#[test]
fn an_unrecorded_planner_is_not_host() {
    let mut s = approved_host_plan();
    s.planner = None;
    assert_eq!(
        build_request(&s, "abc"),
        Err(BuildRefusal::PlannerNotRecorded)
    );
    assert_ne!(
        build_request(&s, "abc"),
        Err(BuildRefusal::PlannerBypassedTransport {
            recorded: "opencode".to_string()
        }),
        "Unknown does not transform into known refusal:"
    );
}

/// A plan made while riding in transport is rejected; an unfamiliar record is named itself.
#[test]
fn opencode_is_named_as_bypassing_the_transport() {
    let mut bypassed = approved_host_plan();
    bypassed.planner = Some("opencode".to_string());
    let refusal = build_request(&bypassed, "abc").expect_err("opencode is not passed:");
    assert_eq!(
        refusal,
        BuildRefusal::PlannerBypassedTransport {
            recorded: "opencode".to_string()
        }
    );
    assert!(refusal.to_string().contains("opencode"), "{refusal}");

    let mut odd = approved_host_plan();
    odd.planner = Some("Turbo".to_string());
    assert_eq!(
        build_request(&odd, "abc"),
        Err(BuildRefusal::PlannerUnknown {
            recorded: "Turbo".to_string()
        })
    );
}

/// The approved plan with a recorded `host` and the same with the same picture gives a request with the same content.
#[test]
fn an_approved_host_plan_becomes_a_request() {
    let request = build_request(&approved_host_plan(), "abc").expect("Plan is approved:");
    assert_eq!(request.goal, "goal");
    assert_eq!(request.allowed_changes, vec!["src/lib.rs".to_string()]);
    assert_eq!(request.checks, vec!["cargo test".to_string()]);
    assert_eq!(request.acceptance, vec!["Test passes".to_string()]);
}

/// Token absence is a separate state, not a "backend that will eventually" back-end.
/// The run does not start, and the reason is precisely the file that is missing.
#[test]
fn the_build_names_the_missing_token() {
    std::env::set_var("STELLWERK_MODEL_BASE_URL", "https://model.example/v1");
    std::env::set_var("STELLWERK_MODEL_ID", "test-model");
    let missing = tmp("token").join("model.token");
    let why = match build_backend_at(&missing) {
        Ok(_) => panic!("Tokens are missing, but the backend is ready:"),
        Err(why) => why,
    };
    assert!(why.contains("model.token"), "{why}");
    assert!(why.contains(&missing.display().to_string()), "{why}");
}

/// The refusal to parse must preserve the evidence: the screen cuts off the answer, and without the file, the reason
/// "Not in format" is uncheckable.
#[test]
fn an_unparsed_reply_is_written_down() {
    let dir = std::env::temp_dir().join(format!(
        "sw-unparsed-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("Directory:");
    let raw = "{\"kind\":\"plan\",\"summary\":\"Truncated:";
    let path = stellwerk_cli::plan::record_unparsed(&dir, raw).expect("Response recorded.");
    assert!(
        path.starts_with(&dir),
        "Path inside repository: {}",
        path.display()
    );
    assert_eq!(std::fs::read_to_string(&path).expect("file"), raw);
}

/// The model sometimes describes the correction as an object. The path is there, and it is also the scope; refusal
/// Here, the parsing would be refused due to form, not content.
#[test]
fn a_plan_with_object_entries_names_the_file() {
    let raw = "{\"kind\":\"plan\",\"summary\":\"Two\",\"goal\":\"Two\",\
        \"allowed_changes\":[{\"file\":\"src/lib.rs\",\"change\":\"Add two\"}],\
        \"acceptance\":[],\"checks\":[],\"constraints\":[]}";
    let Reply::Plan { draft, .. } = parse_reply(raw) else {
        panic!("Plan not decomposed: {raw}");
    };
    assert_eq!(draft.allowed_changes, vec!["src/lib.rs".to_string()]);
}

/// And an object without a path is not a plan with an empty scope, but an unparseable answer.
#[test]
fn a_scope_entry_without_a_file_is_not_guessed() {
    let raw = "{\"kind\":\"plan\",\"summary\":\"Two\",\"goal\":\"Two\",\
        \"allowed_changes\":[{\"change\":\"Add two\"}],\
        \"acceptance\":[],\"checks\":[],\"constraints\":[]}";
    assert!(matches!(parse_reply(raw), Reply::Unrecognized { .. }));
}

fn outcome(decision: CallVerdict, output: &str) -> BuildOutcome {
    BuildOutcome {
        model_turns: 2,
        gate_requests: 0,
        gate: vec![],
        output: output.to_string(),
        decision,
        candidate: vec![],
    }
}

/// One line of Build bears all four facts: authorization solution, number of steps in the model, gate solution, and agent's answer. The policy denial should not lose, and an empty agent's answer should be pretending to be success or a suffix.
/// The policy denial should not be lost, and an empty agent's answer should be pretending to be success or a suffix.
/// The agent's answer should not be empty, and it should be pretending to be success or a suffix.
#[test]
fn build_status_names_every_decision() {
    let allow = build_status(&outcome(CallVerdict::Allow, "Agent responded"));
    assert!(allow.contains("verdict: Allow"), "{allow}");
    assert!(allow.contains("model turns 2"), "{allow}");
    assert!(allow.contains("no decisions"), "{allow}");
    assert!(allow.contains("Agent responded"), "{allow}");

    let deny = build_status(&outcome(
        CallVerdict::Deny {
            reason: "Policy prohibits bash".to_string(),
        },
        "",
    ));
    assert!(
        deny.contains("verdict: Deny reason=Policy prohibits bash"),
        "{deny}"
    );
    assert!(deny.contains("empty agent reply"), "{deny}");
    assert_ne!(deny, "Build: ");
    assert!(!deny.ends_with("· output: "), "{deny}");

    let suspended = build_status(&outcome(CallVerdict::Suspended, "Suspended"));
    assert!(suspended.contains("verdict: Suspended"), "{suspended}");

    let ask = build_status(&outcome(CallVerdict::Ask, "Ask a person"));
    assert!(ask.contains("verdict: Ask"), "{ask}");
}
