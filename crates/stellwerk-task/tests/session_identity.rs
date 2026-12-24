//! M5/packet-08 specification: session identity and authorized tools.
//!
//! Verifies refusal, not description: subagent does not receive anything beyond the parent.
//! Truncation set — error, not a shortened list, 'codemode disabled' is considered.
//! Only proven after configuration load. Fixture does not create or run anything.
//! Therefore, refusal here cannot be issued by the fixture — as in `sandbox_bwrap.rs`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use stellwerk_task::m5::session_identity::{
    CallSource, CodemodeState, IdentityError, SessionDescription, ToolSet,
};

/// Time limit in description — data, not execution budget: it is considered.
/// Initiating (`m5::EngineAdapter::session`The two incidents would be one.
/// Codemode's name is known by Pi.
const LIMIT: Duration = Duration::from_secs(30);

/// It is not a point (a) that is not included. `docs/PI_1_0_2_PROBE.md`It is not included, so it cannot be "enabled by default".
/// The check list is not a prohibition.
const CODEMODE: &str = "codemode";

/// The check list is a list, not a prohibition.
fn listed(tools: &[&str]) -> ToolSet {
    ToolSet::listed(tools).expect("explicit list without codemode")
}

/// The check list is a list, not a prohibition. `Debug` The check list is not read with quotes.
fn names_of(tools: &ToolSet) -> String {
    tools.names().join(",")
}

/// The fixture's working directory is created.
/// The existence of the directory is not related to it — it is handled by the run.
fn work_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("sw-p08-{tag}"))
}

/// Session with a verified "codemode disabled after configuration load": otherwise, the refusal would have been
/// for unverified disable (p. 8).
fn session_in(work: &Path, tools: &ToolSet) -> SessionDescription {
    let off = CodemodeState::AbsentAfterConfigLoad;
    SessionDescription::new("m5-p08", work, tools.clone(), LIMIT, off)
        .expect("description compiled")
}

/// The engine takes the real working directory and the listed tools.
/// The identifier goes into the log and the report. Control is mandatory: the session catalog does not match the process catalog, so equality proves that the value came from the description, not from the environment — there is no place for secrets in the environment.
/// Explicit list: the tool is not in the list — it is not available, not "allowed if not forbidden". And an empty list does not mean "allowed everything that is not forbidden".
/// P. 5: the identifier recovers who worked with it and with what permissions. The log and report are different documents, and the identifier must be in both. The IDENTITY CHECK must be constant, not a call.
#[test]
fn the_engine_is_given_exactly_the_working_directory_and_the_listed_tools() {
    let work = work_root("engine");
    let tools = listed(&["read", "grep"]);
    let session = session_in(&work, &tools);

    assert_ne!(
        work,
        std::env::current_dir().expect("process catalog"),
        "session catalog must differ from process catalog"
    );
    assert_eq!(session.cwd(), work.as_path());
    assert_eq!(session.limit(), LIMIT);
    // The explicit list: the tool is not in the list — it is not available, not "allowed if not forbidden". And an empty list does not mean "allowed everything that is not forbidden".
    // P. 5: the identifier recovers who worked with it and with what permissions. The log and report are different documents, and the identifier must be in both. The IDENTITY CHECK must be constant, not a call.
    assert_eq!(names_of(session.tools()), "read,grep");
    assert!(!session.tools().holds("write"));
    assert!(!session.tools().holds(CODEMODE));
    let empty = listed(&[]);
    assert_eq!(names_of(&empty), "");
    assert!(!empty.holds("read"));
    // The explicit list: the tool is not in the list — it is not available, not "allowed if not forbidden". And an empty list does not mean "allowed everything that is not forbidden".
    // P. 5: the identifier recovers who worked with it and with what permissions. The log and report are different documents, and the identifier must be in both. The IDENTITY CHECK must be constant, not a call.
    // The explicit list: the tool is not in the list — it is not available, not "allowed if not forbidden". And an empty list does not mean "allowed everything that is not forbidden". `id()`: `contains(id())` P. 5: the identifier recovers who worked with it and with what permissions. The log and report are different documents, and the identifier must be in both. The IDENTITY CHECK must be constant, not a call.
    // «`id()` Returned an empty string — it would go unnoticed. `cargo mutants`.
    let (journal, report) = (session.journal_line("start"), session.report());
    for text in [&journal, &report] {
        assert!(text.contains("m5-p08"), "{text}");
    }
    assert_eq!(session.id(), "m5-p08");
    assert!(report.contains(&names_of(&tools)), "{report}");
    assert!(report.contains("30s"), "time limit — in report: {report}");
}

/// P. 3: The request is rejected by the parent gate in full. Partial delivery is not allowed — this is not an issue.
/// In a polite way: a trimmed set from the parent and there is a leftover.
#[test]
fn a_subagent_asking_beyond_its_parent_is_refused_whole_and_leaks_no_remainder() {
    let parent = listed(&["read", "grep"]);
    // Control: exactly the tools that the parent has — otherwise, a refusal below.
    // It could have given itself, but it would have denied everything.
    let exact = stellwerk_task::m5::session_identity::grant(&parent, &["read"]);
    assert_eq!(names_of(&exact.expect("parent — allowed")), "read");

    let asked = ["read", "write", "net"];
    match stellwerk_task::m5::session_identity::grant(&parent, &asked) {
        Err(IdentityError::Escalation { requested, absent }) => {
            assert_eq!(requested, ["read", "write", "net"]);
            // The culprit is named completely: "not enough write and net", not "not enough everything".
            assert_eq!(absent, ["write", "net"]);
        }
        // A shortened list would be a success with other permissions — and this is not a refusal.
        other => panic!("request wider than parent — denial, not {other:?}"),
    }
}

/// The promised number of tools and the provided list must match. Discrepancy is
/// a refusal, not a quiet truncation: a truncated set appears as a successful run
/// with other permissions, and this cannot be diagnosed.
#[test]
fn a_truncated_tool_list_is_an_error_and_never_a_shorter_one() {
    // Promised three, delivered one: the list lost its tail on the way.
    match ToolSet::exactly(3, &["read"]) {
        Err(IdentityError::Truncated { promised, given }) => {
            assert_eq!((promised, given), (3, 1));
        }
        other => panic!("truncation — error, not {other:?}"),
    }
    // Also, the repetition is an elongation: two places for one tool — it's one tool, and the promise
    // of two is not fulfilled. A quiet duplication would provide a set with the permissions not requested.
    match ToolSet::exactly(2, &["read", "read"]) {
        Err(IdentityError::Truncated { promised, given }) => {
            assert_eq!((promised, given), (2, 1));
        }
        other => panic!("repetition — also truncation, not {other:?}"),
    }
    // The match passes — otherwise "slicing is forbidden" would read as "list is forbidden".
    let exact = ToolSet::exactly(2, &["read", "grep"]).expect("promise fulfilled");
    assert_eq!(names_of(&exact), "read,grep");
}

/// Paragraph 6 and paragraph 9: the nested call is marked `parentToolCallId` (test (a): the same hooks
/// `tool_call`, the same field), it is recognized and passes a new check, with the original rights.
/// The origin does not provide anything: the same solution as the direct call.
#[test]
fn a_nested_call_is_checked_afresh_while_an_unrecognised_source_is_refused() {
    let session = session_in(&work_root("nested"), &listed(&["read"]));

    let direct = session.adjudicate("read", None).expect("direct call");
    let nested = session
        .adjudicate("read", Some("toolu_parent"))
        .expect("nested call");
    // The same rights, the source is visible, and none of the fields of the solution comes from the parent.
    assert_eq!(
        (direct.session, &direct.tool),
        (nested.session, &nested.tool)
    );
    assert_eq!(direct.source, CallSource::Direct);
    assert_eq!(
        nested.source,
        CallSource::Nested {
            parent_tool_call_id: "toolu_parent".to_owned(),
        }
    );
    // The absence of an instrument from the parent invalidates the nested call: knowledge of the origin
    // nothing inherits, so the check for the nested one is refused.
    for source in [None, Some("toolu_parent")] {
        let refused = session.adjudicate("write", source);
        assert!(
            matches!(refused, Err(IdentityError::NoSuchTool { .. })),
            "{source:?}"
        );
    }
    // Empty origin identifier is NOT a direct call: source is not identified, and
    // silently "well, without a parent" would have resulted in a refusal for permission.
    match session.adjudicate("read", Some("   ")) {
        Err(IdentityError::UnrecognisedSource {
            parent_tool_call_id,
        }) => {
            assert_eq!(parent_tool_call_id, "   ");
        }
        other => panic!("unidentified source — refusal, not {other:?}"),
    }
}

/// Paragraph 7 and paragraph 8: codemode is not included in working and operator sessions — it does not enter
/// the set, and "disabled by flag" is not considered evidence, because codemode
/// Connects itself via MCP. Three states, not a flag: unverified shutdown.
/// Equals unverified startup.
#[test]
fn codemode_is_not_in_the_set_and_its_absence_counts_only_after_the_config_load() {
    // It cannot be included in the set — even if it was requested.
    match ToolSet::listed(&[CODEMODE, "read"]) {
        Err(IdentityError::CodemodeInSet { tool }) => assert_eq!(tool, CODEMODE),
        other => panic!("codemode in set — refusal, not {other:?}"),
    }
    let work = work_root("codemode");
    let tools = listed(&["read"]);
    let new = |state| SessionDescription::new("m5-p08", &work, tools.clone(), LIMIT, state);
    // Not checked after configuration load — this is the absence of data, not "shutdown".
    match new(CodemodeState::Unverified) {
        Err(IdentityError::CodemodeUnverified) => {}
        other => panic!("unverified shutdown — refusal, not {other:?}"),
    }
    // Connected itself (via MCP): the culprit is named, otherwise "shutdown" and "connected" would be the same.
    match new(CodemodeState::Attached { via: "mcp" }) {
        Err(IdentityError::CodemodeAttached { via }) => assert_eq!(via, "mcp"),
        other => panic!("codemode after configuration — refusal, not {other:?}"),
    }
    // End-to-end shutdown is the only path, and there is no session codemode.
    let session = new(CodemodeState::AbsentAfterConfigLoad).expect("shutdown verified");
    assert!(!session.tools().holds(CODEMODE));
    // Without an identifier, you cannot assemble a session: "Someone worked without a name" during the parsing.
    // distinguish from "no one worked" (law 6).
    let unnamed = CodemodeState::AbsentAfterConfigLoad;
    match SessionDescription::new(" ", &work, tools, LIMIT, unnamed) {
        Err(IdentityError::Unnamed) => {}
        other => panic!("without identifier — exactly refusal of name, not {other:?}"),
    }
}

/// forbidden: path outside the working directory does not pass — after normalization. `..`, lexically
/// End-to-end acceptance is mandatory: the path inside must be traversed, otherwise, the fixture would have denied.
/// It would have denied everything.
#[test]
fn a_path_that_leaves_the_working_directory_does_not_pass_while_one_inside_does() {
    let work = work_root("inside");
    let session = session_in(&work, &listed(&["read"]));
    let inside = work.join("nested/state.txt");
    assert_eq!(session.inside(&inside).expect("inside"), inside.as_path());

    // The normalized path, not the one plugged into the input. `..` It's already split.
    let outside = work.parent().expect("root").join("outside.txt");
    // The output is derived from the fixture's directory, not stored as a constant: depth
    // `temp_dir` Machine property and measurement `cargo mutants` Replaces `TMPDIR`Constant
    // "stray" would fail there on a WRONG expectation, and the fixture would reject.
    let up = work
        .parent()
        .and_then(Path::parent)
        .expect("Two levels up")
        .join("stray");
    let escapes = [
        (work.join("../outside.txt"), outside.clone()),
        (work.join("nested/../../outside.txt"), outside),
        (
            Path::new("/etc/shadow").to_path_buf(),
            PathBuf::from("/etc/shadow"),
        ),
        // `..` Up doesn't go up the sandbox's root, and the exit is still denied.
        (work.join("..").join("..").join("stray"), up),
    ];
    for (escape, normalised) in escapes {
        match session.inside(&escape) {
            Err(IdentityError::Outside { root, path }) => {
                assert_eq!(root, work, "Root named, not replaced");
                assert_eq!(path, normalised, "The culprit named after `..`");
            }
            other => panic!("outside path — refusal, not a run {other:?}"),
        }
    }
}
