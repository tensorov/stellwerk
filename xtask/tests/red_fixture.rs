//! The inverted RED gate tool: a test that always falls.
//!
//! It is not a forgotten job, but an measuring tool. It always lies in the tree
//! and always falls; the overall run of it does not see because the target is closed
//! characteristic `red-fixture` (ADR-0004).
//!
//! It exists because "accepts red" cannot be proven otherwise: before
//! F-31, positive fixture was taking over someone else's red binary and dried out
//! exactly at the moment of merge (F-26, then F-31 on `session_failure`).

/// falls correctly `assert`, but not `#[ignore]` and not `#[should_panic]`.
/// The gate classifies the return code, so the instrument must give the exact 101,
/// which is already recognized — otherwise it would have certified an arbitrary error.
#[test]
fn red_fixture_is_red_by_construction() {
    assert!(
        false,
        "It is a tool, not a forgotten job: the inverted RED gate must see through \
         It cannot be accidentally faded. The overall run of this target does not \
         collect — it is only triggered by a condition `red-fixture`."
    );
}
