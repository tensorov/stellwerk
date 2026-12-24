use crate::execution::{
    EngineProfile, ExecutionRefusal, ExecutionSpec, ResolvedExecution, REGISTRY,
};
use serde::{Deserialize, Serialize};
use stellwerk_core::contract::{DataClass, TaskLimits, TaskSpec};
use thiserror::Error;

// ═══════════════════════════════════════════════════════════════════════════
// Errors
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Debug, Error)]
pub enum TaskFileError {
    #[error("TOML parse error: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("validation error: {0}")]
    Validation(String),
    /// Field `profile` not named at all. Separate variant, not `Validation`:
    /// absence of data — a state different from an invalid value, and
    /// substituted `pi` would make rejection indistinguishable from agreement.
    #[error("task.toml does not name `profile`: the engine profile must be explicit")]
    MissingProfile,
    /// Profile is named, but the registry of this assembly does not permit it. The value
    /// is read and rejected — this is not the same as absence of a field.
    #[error("profile `{profile}` is not allowed: registry holds {known:?}")]
    UnknownProfile {
        /// Named, but unauthorized value.
        profile: String,
        /// What is actually allowed in this package.
        known: Vec<String>,
    },
    /// The launch program is not named: `program` empty. A separate state, not
    /// `MissingProfile` and not the default value: the profile is named, but to launch
    /// nothing, and an empty line should not be read as consent to something.
    #[error("task does not name `program`: it is blank, so there is nothing to launch")]
    EmptyProgram,
    /// The file is not read. A separate option, not Validation: absence of the file —
    /// this is an operational error, and it cannot be confused with a typo in the content.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

// ═══════════════════════════════════════════════════════════════════════════
// TOML Task Schema
// ═══════════════════════════════════════════════════════════════════════════

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskFile {
    #[serde(rename = "task")]
    pub spec: TaskFileSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskFileSpec {
    pub id: String,
    pub goal: String,
    pub workspace_ref: String,
    pub model_ref: String,
    pub packet: String,
    /// Named Engine. `None` — fields are absent; this is NOT `pi` default, but
    /// absence of data, which `resolve` converts to `MissingProfile`.
    /// `#[serde(default)]` here intentionally omitted: the default erases the difference
    /// between 'not named' and 'explicitly named'.
    pub profile: Option<String>,
    #[serde(default)]
    pub limits: TaskFileLimits,
    #[serde(default)]
    pub evidence_policy: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskFileLimits {
    pub max_files: u32,
    pub max_diff_lines: u32,
    pub timeout_seconds: u64,
    pub max_retries: u32,
    pub context_budget_tokens: u64,
    pub data_class: DataClass,
}

impl Default for TaskFileLimits {
    fn default() -> Self {
        Self {
            max_files: 0,
            max_diff_lines: 0,
            timeout_seconds: 0,
            max_retries: 0,
            context_budget_tokens: 0,
            data_class: DataClass::Internal,
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Public API (stub — packet-02)
// ═══════════════════════════════════════════════════════════════════════════

impl TaskFile {
    /// Load TaskFile from TOML string and check what is not expressed by types.
    ///
    /// Validation checks are significant: `deny_unknown_fields` rejects typo
    /// in the name of the key, but does not reject `max_files = 0`, and the zero limit is silently
    /// would disable the task limit.
    pub fn from_toml_str(s: &str) -> Result<Self, TaskFileError> {
        let file: Self = toml::from_str(s)?;
        file.validate()?;
        Ok(file)
    }

    /// Read TaskFile from the disk.
    pub fn load(path: &std::path::Path) -> Result<Self, TaskFileError> {
        let raw = std::fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    /// Find the named profile in the registry of this assembly. Privately: access is allowed from outside
    /// is only through `resolve(program)`, which returns the found profile in
    /// `execution::resolve`; the second public resolution path would diverge from it.
    ///
    /// The absence of the field (`None`) — `MissingProfile`, not substitution `pi`.
    /// The named value is searched in `REGISTRY`, the only source of truth on
    /// approved engines; `UnknownProfile` refers to the deviated name and what
    /// is generally allowed. Two different refusals are sufficient to distinguish between 'not named' and
    /// ‘incorrectly named’ cannot be confused.
    fn resolve_profile(&self) -> Result<&'static EngineProfile, TaskFileError> {
        let Some(profile) = self.spec.profile.as_deref() else {
            return Err(TaskFileError::MissingProfile);
        };
        REGISTRY
            .find(profile)
            .ok_or_else(|| TaskFileError::UnknownProfile {
                profile: profile.to_owned(),
                known: REGISTRY.engines(),
            })
    }

    /// Allowing a run: the named profile and program pass through
    /// `execution::resolve` — the only point of allowance. The program is taken from
    /// arguments, engine — from the allowed profile.
    ///
    /// Empty program — `EmptyProgram`: profile named, but nothing to run.
    pub fn resolve(&self, program: &str) -> Result<ResolvedExecution, TaskFileError> {
        let profile = self.resolve_profile()?;
        let spec = ExecutionSpec {
            program: program.to_owned(),
            engine: profile.engine().to_owned(),
        };
        crate::execution::resolve(Some(&spec), &REGISTRY).map_err(|refusal| match refusal {
            ExecutionRefusal::EmptyProgram => TaskFileError::EmptyProgram,
            ExecutionRefusal::UnknownProfile { engine, known } => TaskFileError::UnknownProfile {
                profile: engine,
                known,
            },
            // Unreachable by construction: `Some(&spec)` always passed, therefore
            // `Absent` nothing to return. Branch left explicitly to indicate a new reason
            // refusal did not dissolve in wildcard; separate option
            // `AbsentExecutionSpec` we don't build - 'specification is not present' here does not occur.
            ExecutionRefusal::Absent => TaskFileError::Validation(
                "execution spec absent: unreachable because resolve always passes Some(&spec)"
                    .to_owned(),
            ),
        })
    }

    fn validate(&self) -> Result<(), TaskFileError> {
        let t = &self.spec;
        // The profile is called first: without a task engine, the task is not executable, and refusal
        // must be about the absence/incorrect profile, not about limits.
        self.resolve_profile()?;
        let bad = |m: String| Err(TaskFileError::Validation(m));
        if t.id.trim().is_empty() {
            return bad("id must be non-empty".into());
        }
        if t.goal.trim().is_empty() {
            return bad("goal must be non-empty".into());
        }
        if t.limits.max_files == 0 {
            return bad("max_files must be > 0".into());
        }
        if t.limits.max_diff_lines == 0 {
            return bad("max_diff_lines must be > 0".into());
        }
        if t.limits.timeout_seconds == 0 {
            return bad("timeout_seconds must be > 0".into());
        }
        Ok(())
    }

    /// Convert to `TaskSpec` contract.
    ///
    /// Structure `TaskSpec` here is NOT duplicated: it is already living in
    /// `stellwerk_core::contract`. Duplication would have gone wrong with the contract at
    /// the very first change of limits.
    pub fn into_spec(self) -> Result<TaskSpec, TaskFileError> {
        let t = self.spec;
        let limits = TaskLimits {
            max_files: t.limits.max_files,
            max_diff_lines: t.limits.max_diff_lines,
            timeout_seconds: t.limits.timeout_seconds,
            max_retries: t.limits.max_retries,
            context_budget_tokens: t.limits.context_budget_tokens,
            data_class: t.limits.data_class,
        };
        Ok(TaskSpec {
            id: t.id,
            goal: t.goal,
            workspace_ref: t.workspace_ref,
            model_ref: t.model_ref,
            packet: t.packet,
            limits,
            evidence_policy: t.evidence_policy,
        })
    }
}
