//! # move the status of the task.
//!
//! `advance` — only one point where the task can be moved to.
//! life cycle. Legality of transition is resolved **contract**
//! (`TaskStatus::can_transition_to`): the scope of the contract's transition would diverge from it when
//! the first change.
//!
//! current state sets **registry** (`status_of`), and not calling the code:
//! accept `from` the call — would mean checking the fictional state, and
//! the check would be there, but to check would be pointless.
//!
//! ## Rejection of packet-05
//!
//! Parameter — `&impl TaskStore`but not prescribed `&dyn TaskStore`trait
//! Returns `impl Future + Send` (RPITIT) and therefore not dyn-compatible
//! (`error[E0038]`can only be fixed by closing the store's closed key.
//! Still have three arguments `from` has not appeared yet.
//!
//! Three steps are mandatory and proceed in this order: read the factual
//! status, ask for the contract, and record conditionally. `update_status` for transitions not
//! it works — it is unconditional and does not check the state.

use stellwerk_core::contract::TaskStatus;
use stellwerk_store::{StoreError, TaskStore};
use thiserror::Error;

use crate::runner::{suspension_status_from, CallVerdict};

// ═══════════════════════════════════════════════════════════════════════════
// Errors
// ═══════════════════════════════════════════════════════════════════════════

/// The progress is refused. Variants are distinguishable because they require different reactions:
/// infrastructure, violation of the contract, lost race, record without a decision.
#[derive(Debug, Error)]
pub enum LifecycleError {
    /// The storage did not read or record the state.
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    /// Self-runt `advance` It did not rise: there is nothing to block it.
    #[error("cannot start runtime: {0}")]
    Runtime(#[from] std::io::Error),
    /// Contract prohibits transition; `from` Read by task, not sent.
    #[error("illegal transition {from:?} -> {to:?}")]
    IllegalTransition { from: TaskStatus, to: TaskStatus },
    /// State was changed by someone else; the trace of the other solution would be erased if it were repeated.
    #[error("state conflict: expected {expected:?}, refused to set {next:?}")]
    StateConflict {
        expected: TaskStatus,
        next: TaskStatus,
    },
    /// The record was recorded as `Blocked` — a request for a decision, not a success.
    #[error("blocked: {0}")]
    Blocked(String),
}

// ═══════════════════════════════════════════════════════════════════════════
// Public API
// ═══════════════════════════════════════════════════════════════════════════

/// Advance the task `id` to the status `next` and return the actually recorded
/// status.
///
/// The record must be conditional: the task can change between reading and writing
/// another execution, and the lost race — `StateConflict`not repeated.
/// The function is synchronous when used with async storage: it blocks the thread on its runtime and does not
/// should go from inside the active (`#[tokio::test]`).
pub fn advance(
    store: &impl TaskStore,
    id: &str,
    next: TaskStatus,
) -> Result<TaskStatus, LifecycleError> {
    let rt = tokio::runtime::Runtime::new()?;

    // Absence of a task — `NotFound`, not `Draft`unknown should not
    // look like a default value.
    let found = rt.block_on(store.status_of(id))?;
    let Some(current) = found else {
        return Err(StoreError::NotFound(format!("task not found: {id}")).into());
    };

    if !current.can_transition_to(next) {
        return Err(LifecycleError::IllegalTransition {
            from: current,
            to: next,
        });
    }

    // The condition on status bears the record: between reading and writing, the state could
    // change another executor. `false` — and inconsistency, and absence of a task;
    // both cases mean refusal, and a repeated unconditional write would have erased the trace
    // a foreign solution.
    if !rt.block_on(store.compare_and_set_status(id, current, next))? {
        return Err(LifecycleError::StateConflict {
            expected: current,
            next,
        });
    }

    // The status in the database already `Blocked`but this is a request for a solution, not an achievement: triggering
    // It is required to know that the record was made. The reason is due to the initiating party.
    if next == TaskStatus::Blocked {
        return Err(LifecycleError::Blocked(format!(
            "task {id} is blocked by the transition {current:?} -> Blocked; the reason is the caller's decision"
        )));
    }

    Ok(next)
}

/// Apply a temporary suspension from the Factual status of the task and return the last recorded status.
/// The recorded status.
///
/// `suspension_status_from` may require several legal steps: `Ask` from
/// `Running` is `Running -> Suspended -> AwaitingHumanValidation`, because
/// a direct transition to the contract contract is prohibited. The cycle is stopped when
/// the next step is illegal (`None`) — this is the absence of a legal continuation, not
/// silent `Suspended`. Absence of a task — `NotFound`, not `None`:
/// an unknown should not look like «there was no transition».
pub fn apply_suspension(
    store: &impl TaskStore,
    id: &str,
    verdict: &CallVerdict,
) -> Result<Option<TaskStatus>, LifecycleError> {
    let rt = tokio::runtime::Runtime::new()?;

    let found = rt.block_on(store.status_of(id))?;
    let Some(mut current) = found else {
        return Err(StoreError::NotFound(format!("task not found: {id}")).into());
    };

    let mut last = None;
    while let Some(next) = suspension_status_from(current, verdict) {
        current = advance(store, id, next)?;
        last = Some(current);
    }
    Ok(last)
}
