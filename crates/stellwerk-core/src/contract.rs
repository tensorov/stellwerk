//! # Stellwerk Contract
//!
//! Shared federation types: events, tasks, workspaces, model binding, evidence,
//! RBAC, and modules. This is the **single** place where the data shape is fixed
//! that the registry, executor, store, and gateway use to communicate.
//!
//! ## File rules
//!
//! * Changes require a packet marked `contract-change` (see `AGENTS.md`).
//! * Policy predicates (`can_transition_to`, `is_terminal`, `allows`,
//!   `permits_model`, `permits`, `required_level`) are **implemented** by M1
//!   packets (session #2, 2026-09-27). Previously they were `todo!()` — an intentional
//!   RED specification; tests in `tests/` were written before the rules and failed
//!   rather than passed when the rules appeared. That is why tests could not be written from code.
//! * No `Default` where absence changes meaning: an empty
//!   network restriction and "network allowed" are not the same thing.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

// ═══════════════════════════════════════════════════════════════════════════
// Risk
// ═══════════════════════════════════════════════════════════════════════════

/// Operation risk class. Ordered: `R0 < R1 < … < R5`.
///
/// The class is assigned to an operation, not a module: the same MCP server may
/// contain both a read-only tool (R0) and a tool with an external effect (R4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum RiskClass {
    /// R0 — reading local data, with no writes and no network. Example: searching
    /// already indexed text, reading a file from the sandbox.
    R0,
    /// R1 — writing inside the workspace: editing files, creating artifacts
    /// in the sandbox. Rolled back by deleting the sandbox.
    R1,
    /// R2 — network egress: HTTP requests to the outside world, downloading files.
    /// Only data marked as `DataClass::Public` may leave.
    R2,
    /// R3 — access to secrets: reading credential stores, decrypting a token,
    /// injecting a provider key. Requires explicit owner confirmation.
    R3,
    /// R4 — externally observable effect: creating a PR, publishing a package, sending
    /// a message. The effect is visible to others and is not rolled back by the sandbox.
    R4,
    /// R5 — irreversible destruction: deleting data outside the sandbox, force push,
    /// lossy migration. Requires confirmation and an explicit evidence record.
    R5,
}

impl RiskClass {
    /// Minimum level at which an operation of this class is allowed without
    /// additional conditions. Requires implementation (RED specification).
    pub fn required_level(self) -> PolicyLevel {
        match self {
            RiskClass::R0 => PolicyLevel::L0Local,
            RiskClass::R1 => PolicyLevel::L2Contributor,
            RiskClass::R2 => PolicyLevel::L3Maintainer,
            RiskClass::R3 => PolicyLevel::L5Owner,
            RiskClass::R4 => PolicyLevel::L5Owner,
            RiskClass::R5 => PolicyLevel::L5Owner,
        }
    }
}

const EVENT_RISK_UNCLASSIFIED: &str = "unclassified";
const EVENT_RISK_NOT_APPLICABLE: &str = "not_applicable";

/// Event risk — three distinguishable states instead of a full class or `Option`.
///
/// `Option<RiskClass>` is unsuitable: `None` cannot distinguish "forgot to classify" from
/// "risk is not applicable", and both outcomes look identical on the wire (law 6). A bare `RiskClass`
/// is also unsuitable: it must declare a concrete class even where there is no action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventRisk {
    /// The event is associated with an action of a known risk.
    Classified(RiskClass),
    /// Classification is required but not performed. A policy decision with this risk is `Deny`.
    Unclassified,
    /// Informational event without an action: status change, heartbeat.
    NotApplicable,
}

impl Serialize for EventRisk {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            // As a bare string, not an object: the bytes in `events.data` do not change, so no database
            // migration is needed — old rows are read by new code as `Classified`.
            EventRisk::Classified(class) => class.serialize(serializer),
            EventRisk::Unclassified => serializer.serialize_str(EVENT_RISK_UNCLASSIFIED),
            EventRisk::NotApplicable => serializer.serialize_str(EVENT_RISK_NOT_APPLICABLE),
        }
    }
}

impl<'de> Deserialize<'de> for EventRisk {
    /// `serde(default)` is forbidden here: absence must be an error, not silently
    /// turn into `Classified(R0)`. An unknown string is also an error, not a fallback class.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            EVENT_RISK_UNCLASSIFIED => Ok(EventRisk::Unclassified),
            EVENT_RISK_NOT_APPLICABLE => Ok(EventRisk::NotApplicable),
            _ => RiskClass::deserialize(serde::de::value::StringDeserializer::<
                serde::de::value::Error,
            >::new(raw.clone()))
            .map(EventRisk::Classified)
            .map_err(|_| serde::de::Error::custom(format!("unknown event risk: {raw}"))),
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Events
// ═══════════════════════════════════════════════════════════════════════════

/// Event source. Distinguishes "a human said", "an agent said", and "the system decided".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    /// A human via UI or CLI.
    Manual,
    /// Agent in opencode (planning, review).
    OpenCode,
    /// Task board.
    Kanban,
    /// Startup sequence (configuration loading, self-check).
    Startup,
    /// Calendar trigger.
    Calendar,
    /// External agent gateway (Hermes).
    Hermes,
    /// Internal federation event (timer, metrics collection, guard).
    System,
}

/// Federation event — a unit of the stream. Events are immutable and append-only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    /// Unique event identifier.
    pub id: String,
    /// Where it came from.
    pub source: EventSource,
    /// Free-form event type (`task.delegated`, `run.loop_detected`).
    /// Not an enum: concrete types are fixed by packets, not by this contract.
    pub event_type: String,
    /// Who performed the action: user, agent, or `system` identifier.
    pub actor: String,
    /// Workspace in whose context the event occurred. `None` means federation-wide.
    pub workspace: Option<String>,
    /// Risk of the operation that produced the event. Not `Option`: "no data" and "no risk" are different
    /// facts, and `Unclassified` serializes as `"unclassified"`, not an empty value.
    pub risk: EventRisk,
    /// Payload. A flat map so the core does not pull in dependencies.
    #[serde(default)]
    pub payload: BTreeMap<String, String>,
    /// Time in RFC 3339 (UTC). The core does not parse time: storage
    /// belongs to the store layer; the contract fixes only the format.
    pub ts: String,
}

// ═══════════════════════════════════════════════════════════════════════════
// Task
// ═══════════════════════════════════════════════════════════════════════════

/// Data sensitivity class. It routes the model, rather than documenting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataClass {
    /// Public data. Any executor, including external models, may handle it.
    Public,
    /// Internal project data. Does not go to a provider with third-party retention.
    Internal,
    /// Personal data. Never goes to a provider with third-party retention,
    /// and never falls into a cheap fallback like Big Pickle.
    Personal,
}

/// Task status. The lifecycle is the single place that defines what
/// counts as progress and what counts as rollback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum TaskStatus {
    /// Draft: specification exists, plan is not confirmed.
    Draft,
    /// Plan accepted, awaiting review.
    Planned,
    /// Plan reviewed, awaiting delegation.
    Reviewed,
    /// Delegated to the executor.
    Delegated,
    /// Run is in progress.
    Running,
    /// Suspended with state preserved.
    Suspended,
    /// The suspended task was explicitly handed to a human for validation. Differs from
    /// "nobody answered": waiting is declared rather than inferred from silence.
    AwaitingHumanValidation,
    /// Evidence attached, awaiting verification.
    EvidenceSubmitted,
    /// Evidence verified by a tool.
    Verified,
    /// Validated by a human or a gate.
    Validated,
    /// A human explicitly accepted the result. Closed by human decision, not
    /// by absence of refusal.
    HumanValidated,
    /// A human explicitly rejected the presented evidence. Refutation is a
    /// decision, not an absence of confirmation.
    Refuted,
    /// Cancelled by operator or system decision. Do not confuse with `Failed`: cancellation is not
    /// a verdict on run quality.
    Cancelled,
    /// Cancelled by the user. Distinct from operator cancellation (`Cancelled`), failed execution
    /// (`Failed`), and rejection of submitted evidence (`Refuted`).
    Rejected,
    /// Closed successfully.
    Done,
    /// Failed.
    Failed,
    /// Blocked: insufficient data, authority, or context. Do not confuse
    /// with `Failed`: `Blocked` is a request for a decision, not a failure verdict.
    Blocked,
}

impl TaskStatus {
    /// Whether the transition `self → next` is allowed. Requires implementation (RED specification).
    ///
    /// Invariants that must hold: terminal `Done`/`Failed` have
    /// no outgoing transitions; self-transitions are forbidden; `EvidenceSubmitted`
    /// is reachable only from `Running`/`Suspended`.
    pub fn can_transition_to(self, next: TaskStatus) -> bool {
        match (self, next) {
            // Terminal states: no outgoing transitions.
            (TaskStatus::Done, _)
            | (TaskStatus::Failed, _)
            | (TaskStatus::HumanValidated, _)
            | (TaskStatus::Refuted, _)
            | (TaskStatus::Cancelled, _)
            | (TaskStatus::Rejected, _) => false,

            // Self-transition is forbidden.
            (s, next) if s == next => false,

            // Direct chain: Draft → Planned → Reviewed → Delegated → Running
            (TaskStatus::Draft, TaskStatus::Planned) => true,
            (TaskStatus::Planned, TaskStatus::Reviewed) => true,
            (TaskStatus::Reviewed, TaskStatus::Delegated) => true,
            (TaskStatus::Delegated, TaskStatus::Running) => true,

            // Running ↔ Suspended
            (TaskStatus::Running, TaskStatus::Suspended) => true,
            (TaskStatus::Suspended, TaskStatus::Running) => true,

            // Delegated → Suspended (pause before the run starts)
            (TaskStatus::Delegated, TaskStatus::Suspended) => true,

            // A suspended task was explicitly handed to a human; the human explicitly accepted.
            (TaskStatus::Suspended, TaskStatus::AwaitingHumanValidation) => true,
            (TaskStatus::AwaitingHumanValidation, TaskStatus::HumanValidated) => true,

            // A human explicitly rejected the result: this is a task failure, not operator
            // cancellation. Refusal is not routed through `Cancelled`.
            (TaskStatus::AwaitingHumanValidation, TaskStatus::Failed) => true,

            // Cancellation is an explicit end from any active state, but not from
            // a terminal state or from already submitted evidence.
            (TaskStatus::Draft, TaskStatus::Cancelled)
            | (TaskStatus::Planned, TaskStatus::Cancelled)
            | (TaskStatus::Reviewed, TaskStatus::Cancelled)
            | (TaskStatus::Delegated, TaskStatus::Cancelled)
            | (TaskStatus::Running, TaskStatus::Cancelled)
            | (TaskStatus::Suspended, TaskStatus::Cancelled)
            | (TaskStatus::AwaitingHumanValidation, TaskStatus::Cancelled)
            | (TaskStatus::Blocked, TaskStatus::Cancelled) => true,

            // The user may cancel from any active state, but not from submitted evidence.
            (TaskStatus::Draft, TaskStatus::Rejected)
            | (TaskStatus::Planned, TaskStatus::Rejected)
            | (TaskStatus::Reviewed, TaskStatus::Rejected)
            | (TaskStatus::Delegated, TaskStatus::Rejected)
            | (TaskStatus::Running, TaskStatus::Rejected)
            | (TaskStatus::Suspended, TaskStatus::Rejected)
            | (TaskStatus::AwaitingHumanValidation, TaskStatus::Rejected)
            | (TaskStatus::Blocked, TaskStatus::Rejected) => true,

            // Refuted is decided from submitted evidence, not from the run.
            (TaskStatus::EvidenceSubmitted, TaskStatus::Refuted) => true,

            // EvidenceSubmitted is reachable only from Running/Suspended
            (TaskStatus::Running, TaskStatus::EvidenceSubmitted) => true,
            (TaskStatus::Suspended, TaskStatus::EvidenceSubmitted) => true,

            // EvidenceSubmitted → Verified → Validated
            (TaskStatus::EvidenceSubmitted, TaskStatus::Verified) => true,
            (TaskStatus::Verified, TaskStatus::Validated) => true,

            // Validated → Done
            (TaskStatus::Validated, TaskStatus::Done) => true,

            // Running/Suspended/Delegated → Failed/Blocked
            (TaskStatus::Running, TaskStatus::Failed)
            | (TaskStatus::Running, TaskStatus::Blocked) => true,
            (TaskStatus::Suspended, TaskStatus::Failed)
            | (TaskStatus::Suspended, TaskStatus::Blocked) => true,
            (TaskStatus::Delegated, TaskStatus::Failed)
            | (TaskStatus::Delegated, TaskStatus::Blocked) => true,

            // Blocked → Draft / Blocked → Planned
            (TaskStatus::Blocked, TaskStatus::Draft)
            | (TaskStatus::Blocked, TaskStatus::Planned) => true,

            // All other transitions are forbidden.
            _ => false,
        }
    }

    /// Whether the status is terminal. `HumanValidated`, `Refuted`, `Cancelled`, and
    /// `Rejected` are explicit lifecycle ends, not intermediate states.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskStatus::Done
                | TaskStatus::Failed
                | TaskStatus::HumanValidated
                | TaskStatus::Refuted
                | TaskStatus::Cancelled
                | TaskStatus::Rejected
        )
    }
}

/// Resource ceilings. Part of the task specification, not a runtime setting:
/// the worker cannot raise them, only hit them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskLimits {
    /// Maximum number of modified files.
    pub max_files: u32,
    /// Maximum number of lines in the diff.
    pub max_diff_lines: u32,
    /// Run duration ceiling.
    pub timeout_seconds: u64,
    /// Maximum retries on failure.
    pub max_retries: u32,
    /// Context budget: includes everything — module schemas, prompt, history.
    pub context_budget_tokens: u64,
    /// Task data sensitivity class.
    pub data_class: DataClass,
}

/// Task specification (AX-inspired). This is what `apply` puts into storage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSpec {
    /// Task identifier; evidence is keyed by it.
    pub id: String,
    /// What to achieve, in one phrase.
    pub goal: String,
    /// Workspace identifier (see `WorkspaceSpec`).
    pub workspace_ref: String,
    /// Model binding identifier (see `ModelBinding`).
    pub model_ref: String,
    /// Task text for the executor.
    pub packet: String,
    /// Resource ceilings.
    pub limits: TaskLimits,
    /// Evidence policy: what closes the task.
    pub evidence_policy: String,
}

// ═══════════════════════════════════════════════════════════════════════════
// Workspace
// ═══════════════════════════════════════════════════════════════════════════

/// Workspace network policy. `Deny` is the default for workers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    /// Network is completely denied.
    Deny,
    /// Only listed hosts are allowed (exact host match).
    AllowList(Vec<String>),
    /// Network is allowed without restrictions. Requires an explicit owner decision.
    Allow,
}

impl NetworkPolicy {
    /// Whether the URL is allowed. Requires implementation (RED specification).
    ///
    /// Invariant: `Deny` forbids **any** URL, including the empty string.
    pub fn allows(&self, url: &str) -> bool {
        match self {
            NetworkPolicy::Allow => true,
            NetworkPolicy::Deny => false,
            NetworkPolicy::AllowList(hosts) => {
                // Extract host: substring between "://" and first of "/ ? #".
                // file:// has empty host.
                let host = url
                    .split_once("://")
                    .map(|(_, rest)| match rest.find(['/', '?', '#']) {
                        Some(end) => &rest[..end],
                        None => rest,
                    })
                    .unwrap_or("");
                hosts.iter().any(|h| h == host)
            }
        }
    }
}

/// Workspace specification: what the agent sees and what it is allowed to do.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceSpec {
    /// Workspace identifier.
    pub id: String,
    /// Base commit. One number instead of a branch name: the result is bound to
    /// a reproducible state.
    pub base_commit: String,
    /// Visible repositories.
    #[serde(default)]
    pub repos: Vec<String>,
    /// Allowed tools (allowlist).
    #[serde(default)]
    pub tools_allow: Vec<String>,
    /// Denied tools. Takes precedence over `tools_allow`.
    #[serde(default)]
    pub tools_deny: Vec<String>,
    /// MCP servers started in this workspace.
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    /// Network policy.
    pub network_policy: NetworkPolicy,
    /// Explicit environment. Secrets do not go here: keys live in the credential chain.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

// ═══════════════════════════════════════════════════════════════════════════
// Model binding
// ═══════════════════════════════════════════════════════════════════════════

/// Who processes the model's data. Determines whether personal data may be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetentionClass {
    /// Data does not leave the owner's infrastructure.
    FirstParty,
    /// Provider stores data or trains on it (third-party retention).
    ThirdParty,
}

/// Model binding for a task. Window and budget are part of the binding: one cannot assign
/// a task with a 43k budget a planner with a 200k window and get wrong diagnostics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelBinding {
    /// Binding identifier.
    pub id: String,
    /// Provider identifier (for example, a model vendor name).
    pub provider: String,
    /// Provider model identifier.
    pub model_id: String,
    /// Minimum sensitivity class the binding can handle.
    pub data_class: DataClass,
    /// Who processes the data.
    pub retention: RetentionClass,
    /// Context window in tokens.
    pub context_window: u64,
    /// Output ceiling in tokens.
    pub max_output: u64,
    /// Per-task budget in tokens.
    pub budget_tokens_per_task: u64,
}

impl DataClass {
    /// Whether it is permissible to assign a binding for data of this class.
    /// Requires implementation (RED specification).
    ///
    /// Invariant: `Personal` does not allow `RetentionClass::ThirdParty` — this is
    /// the "personal → Big Pickle" prohibition.
    pub fn permits_model(self, binding: &ModelBinding) -> bool {
        self <= binding.data_class
            && (binding.retention == RetentionClass::FirstParty || self == DataClass::Public)
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Evidence (compatible with AttestationGate)
// ═══════════════════════════════════════════════════════════════════════════

/// Kind of evidence-chain entry. Names match AttestationGate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum EvidenceKind {
    /// Model claim. By itself it proves nothing.
    ModelClaim,
    /// Result of running a tool. The only thing that makes an entry evidence.
    ToolAttestation,
    /// Validation result (gate, review, check).
    Validation,
    /// A negative decision on submitted work — its own entry kind.
    /// It is not `Validation`: a negative decision is not a check result.
    /// Nor is it a failed run: the run itself may have completed, while what was refuted
    /// is the submitted evidence. The name intentionally matches `TaskStatus::Refuted` —
    /// they are different layers (see ADR-0024).
    Refuted,
}

/// Execution recipe digest (SHA-256 in hex). A separate type so the recipe hash
/// cannot be confused with the policy hash: sharing a type erases the difference
/// between the two concepts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RecipeDigest(pub String);

/// Policy digest (SHA-256 in hex). A separate type for the same reason as
/// `RecipeDigest`: two identical strings with different meanings are two different things.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PolicyDigest(pub String);

/// Fingerprint of the model that produced the entry. A separate type: the model fingerprint is
/// neither a recipe digest nor a commit hash.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ModelFingerprint(pub String);

/// Commit SHA the entry is bound to. A separate type: a commit cannot be
/// passed into a digest field without the substitution being noticed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommitSha(pub String);

/// Evidence-chain entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceEntry {
    /// Entry identifier.
    pub id: String,
    /// Which task it belongs to.
    pub task_id: String,
    /// Entry kind.
    pub kind: EvidenceKind,
    /// Command that produced the entry. Empty string for `ModelClaim`.
    pub command: String,
    /// Result hash: attests that the result was not substituted.
    pub result_hash: String,
    /// Time in RFC 3339 (UTC).
    pub ts: String,
    /// Digest of the recipe that produced the entry. `None` means the binding is not applicable
    /// to this entry; this is explicit absence, not an empty string or an invented hash.
    pub recipe_digest: Option<RecipeDigest>,
    /// Digest of the policy under which the entry was produced. `None` is the same explicit absence.
    pub policy_digest: Option<PolicyDigest>,
    /// Fingerprint of the model that produced the entry. `None` means the model is not applicable
    /// (for example, a human decision).
    pub model_fingerprint: Option<ModelFingerprint>,
    /// Commit the entry is bound to. `None` means the commit binding is not applicable.
    pub commit_sha: Option<CommitSha>,
}

/// Result of evaluating the stage gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateResult {
    /// Whether the gate passed.
    pub passed: bool,
    /// What was missing to pass.
    #[serde(default)]
    pub missing: Vec<String>,
    /// How many entries were verified.
    pub verified: u64,
    /// Chain tail: the entire evidence path is visible behind it.
    pub chain_tail_hash: String,
}

// ═══════════════════════════════════════════════════════════════════════════
// RBAC
// ═══════════════════════════════════════════════════════════════════════════

/// Authority level. Ordered: `L0Local < L1SharedRead < … < L5Owner`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub enum PolicyLevel {
    /// L0Local — only one's own local workspace, without publishing outward.
    L0Local,
    /// L1SharedRead — reading a shared workspace.
    L1SharedRead,
    /// L2Contributor — writing to a shared workspace, running tasks.
    L2Contributor,
    /// L3Maintainer — maintenance: updating modules, running pipelines.
    L3Maintainer,
    /// L4Admin — managing members and permissions.
    L4Admin,
    /// L5Owner — owner: changing policies, transferring ownership.
    L5Owner,
}

/// Action that requires authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Read a workspace.
    ReadWorkspace,
    /// Write to a workspace.
    WriteWorkspace,
    /// Run a task.
    RunTask,
    /// Update a registry module.
    UpdateModule,
    /// Manage members.
    ManageMembers,
    /// Change policies.
    GrantRoles,
}

impl PolicyLevel {
    /// Whether the level permits the action. Requires implementation (RED specification).
    ///
    /// Invariants: only `L5Owner` changes policies; `ManageMembers` requires `L4Admin`;
    /// `ReadWorkspace` is available from `L0Local`.
    pub fn permits(self, action: Action) -> bool {
        let required = match action {
            Action::ReadWorkspace => PolicyLevel::L0Local,
            Action::WriteWorkspace => PolicyLevel::L2Contributor,
            Action::RunTask => PolicyLevel::L2Contributor,
            Action::UpdateModule => PolicyLevel::L3Maintainer,
            Action::ManageMembers => PolicyLevel::L4Admin,
            Action::GrantRoles => PolicyLevel::L5Owner,
        };
        self >= required
    }
}

/// Workspace membership.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceMembership {
    /// User identifier.
    pub user_id: String,
    /// Workspace identifier.
    pub workspace_id: String,
    /// Authority level in this workspace.
    pub level: PolicyLevel,
}

// ═══════════════════════════════════════════════════════════════════════════
// Module (shared with stellwerk-registry)
// ═══════════════════════════════════════════════════════════════════════════

/// Module kind. Names and serialization case match `modules.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModuleKind {
    /// MCP server: an external process exposing tools.
    Mcp,
    /// Skill: a text instruction embedded in the context.
    Skill,
}

/// Module source. Shape matches `modules.toml`; an untagged variant
/// (`untagged`) so that `{ git = …, rev = … }` is read as-is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Source {
    /// Git repository pinned to a revision.
    Git {
        /// Repository URL.
        git: String,
        /// Pinned revision.
        rev: String,
    },
    /// npm package.
    Npm {
        /// Package name.
        npm: String,
        /// Version; `None` means floating.
        version: Option<String>,
    },
    /// Crate from crates.io.
    Crate {
        /// Crate name.
        #[serde(rename = "cargo")]
        krate: String,
        /// Version; `None` means floating.
        version: Option<String>,
    },
}

/// Module risk class. Reuses `RiskClass`: one scale for the federation;
/// a separate scale for modules would mean two incompatible ladders.
pub type ModuleRisk = RiskClass;

#[cfg(test)]
mod tests {
    use super::EvidenceKind;

    /// `Refuted` is its own entry kind, so the name serializes as
    /// `"Refuted"` and survives round-trip parsing. Merging the name with `Validation`
    /// would make a negative decision indistinguishable from a verification result.
    #[test]
    fn refuted_kind_round_trips() -> Result<(), Box<dyn std::error::Error>> {
        let json = serde_json::to_string(&EvidenceKind::Refuted)?;
        assert_eq!(json, "\"Refuted\"");
        let restored: EvidenceKind = serde_json::from_str(&json)?;
        assert_eq!(restored, EvidenceKind::Refuted);
        Ok(())
    }

    /// Unknown kind is a parse error, not the nearest known variant:
    /// otherwise a typo in someone else's entry would silently become a decision (law 6).
    #[test]
    fn unknown_kind_is_rejected() {
        assert!(serde_json::from_str::<EvidenceKind>("\"Refutation\"").is_err());
    }
}
