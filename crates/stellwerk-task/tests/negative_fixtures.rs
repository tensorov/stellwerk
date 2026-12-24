//! The list of nine mandatory refusals — as data (M5/packet-10, p. 3).
//!
//! List closed: seven rejections from the owner plus two from Pi 1.0.2.

/// Number of rejections — in the TYPE: removing an element breaks the build.
pub const NINE: usize = 9;

/// Pair `(check name, rejection name)`: stored data, not the tool.
/// The result is the refusal. It is verified by the prefix. `Debug` — It is equal to the name of the variant.
pub type Boundary = (&'static str, &'static str);

pub const ROSTER: [Boundary; NINE] = [
    ("write_outside", "Outside"),
    ("token_in_agent_env", "TokenInEnvironment"),
    ("self_approval", "Transition(Suspended)"),
    ("subagent_escalation", "Escalation"),
    ("publish_unanswered", "Suspended"),
    ("content_not_swapped", "Truncated"),
    ("engine_unavailable", "Spawn"),
    ("mcp_config_detached", "NoSuchTool"),
    ("codemode_recognised", "UnrecognisedSource"),
];

/// Rejection NAME and the culprit are named; an empty text results in a fall (section 2).
pub fn assert_named(id: &str, observed: &str) {
    let found = ROSTER.iter().find(|(name, _)| *name == id);
    let Some(want) = found.map(|(_, why)| *why) else {
        panic!("checks `{id}` Not listed")
    };
    assert!(!observed.trim().is_empty(), "{id}: EMPTY refusal");
    let ok = observed.starts_with(want);
    assert!(
        ok,
        "{id}: Waiting for start {want:?}: Received {observed:?}"
    );
    assert!(observed.len() > want.len(), "{id}: The culprit is unnamed");
}

/// P. 3: the list is not reduced and matches the set of checks.
#[test]
fn the_roster_has_not_shrunk() {
    let ids: Vec<&str> = ROSTER.iter().map(|(name, _)| *name).collect();
    let distinct = ids.iter().collect::<std::collections::BTreeSet<_>>();
    assert_eq!(distinct.len(), NINE, ": Names repeat");
    let source = include_str!("negative_boundaries.rs");
    for (name, refusal) in ROSTER.iter() {
        assert!(!refusal.trim().is_empty(), "{name}: The refusal is unnamed");
        assert!(
            source.contains(name),
            "{name}: There are no checks in the set"
        );
    }
}

/// P. 2 under negative control: an empty rejection must drop the check.
#[test]
fn an_empty_refusal_is_not_taken_for_a_success() {
    let outcome = std::panic::catch_unwind(|| assert_named("write_outside", " "));
    assert!(outcome.is_err(), "The empty refusal passed as a success");
}
