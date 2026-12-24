//! # ExecutionSpec: how the agent is executed, and refusal, until it is named
//!
//! `TaskSpec` answers the question 'what to do'. The question 'how to execute' is about the run, and
//! `store`, which stores `TaskSpec`, know about the launch should not (ADR-0015, solution 1).
//! Mixing them would mean pushing the agent's program into the task contract, and it's already without
//! `Default`: new required field would break fifteen foreign literals `TaskSpec`.
//!
//! Law 6 here - is not an ornament. «`ExecutionSpec` no», «`ExecutionSpec` exists, but `program`
//! empty
//! one does not become another: `Default`, `#[serde(default)]` and 'no response means'
//! launching what is configured is prohibited. Refusal is returned BEFORE launch: neither process, nor
//! sandbox exists when it does not, and this function has no means to create them.
//!
//! RED N1-02: body `resolve` — `unimplemented!()`.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// How to perform the task: program and engine. Both fields are required.
///
/// `Default` no and `#[serde(default)]` no intention: missing field — this is absence
/// data, and it must become an error in parsing, not an empty line indistinguishable from
/// conscious `program = ""`. Empty line on input is stopped `resolve`, not
/// by default substitution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionSpec {
    /// Path or name of the executable file
    pub program: String,
    /// Identifier: engine; from it, the profile is selected from the registry.
    pub engine: String,
}

/// Allowed engine profile. The profile names the engine and its arguments for running; the program
/// comes from `ExecutionSpec` separately, so that "what to run" is named exactly one
/// source, not two, silently diverging.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EngineProfile {
    engine: &'static str,
    args: &'static [&'static str],
}

impl EngineProfile {
    /// Profile from the identifier of the engine and its arguments.
    pub const fn new(engine: &'static str, args: &'static [&'static str]) -> Self {
        Self { engine, args }
    }

    /// Engine identifier — registry key and what goes into evidence.
    pub fn engine(&self) -> &'static str {
        self.engine
    }

    /// Arguments with which the profile launches the engine. An empty list is «without
    /// arguments, not "arguments not provided": list is provided here, in the code.
    pub fn args(&self) -> &'static [&'static str] {
        self.args
    }
}

/// Registry of allowed profiles. Lives in CODE, not in repository config. Empty registry
/// Valid and refuses everything: "nothing is allowed" distinctly from "everything is allowed", otherwise
/// The registry would not be a registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineRegistry {
    profiles: &'static [EngineProfile],
}

impl EngineRegistry {
    /// A registry of an explicit list. There is no other constructor: a registry compiled from the environment,
    /// would be different in each terminal.
    pub const fn of(profiles: &'static [EngineProfile]) -> Self {
        Self { profiles }
    }

    /// Find the profile by engine identifier. `None` means 'not allowed' — exactly this and
    /// is a rejection of the registry, not 'take something suitable'.
    pub fn find(&self, engine: &str) -> Option<&EngineProfile> {
        self.profiles
            .iter()
            .find(|profile| profile.engine == engine)
    }

    /// List of allowed engines — for a refusal, which is obligated to name, what was possible.
    pub fn engines(&self) -> Vec<String> {
        self.profiles
            .iter()
            .map(|profile| profile.engine.to_owned())
            .collect()
    }
}

/// Profiles allowed in this build. `pi` — the only allowed profile (run —
/// N2-00). The second live profile would make the claim «was executed exactly
/// authorized engine» undemonstrable: the run would stop naming exactly one engine. The list is defined
/// here, in the code, and lives here as data, not as a branch in `resolve`.
pub const ALLOWED_PROFILES: &[EngineProfile] = &[EngineProfile::new("pi", &[])];

/// Registry of this assembly.
pub const REGISTRY: EngineRegistry = EngineRegistry::of(ALLOWED_PROFILES);

/// Snapshot of a run that is placed next to the specification. Owned fields: profile —
/// links to the static registry, and the record in evidence must be readable without the registry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunExecution {
    /// Program of the run.
    pub program: String,
    /// Identifier of the permitted engine.
    pub engine: String,
    /// Arguments of the profile, snapped at the time of resolution.
    pub args: Vec<String>,
}

/// Refusal before launch. Options do not merge or collapse into a line: "configuration not found",
/// "program is empty" and "engine not allowed" are fixed differently, and one, issued as
/// another, — this is the defect against which law 6 was written.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ExecutionRefusal {
    /// `ExecutionSpec` it is completely absent. This is NOT «empty program».
    #[error("no execution spec is configured: nothing names a program to launch")]
    Absent,
    /// `ExecutionSpec` exists, but `program` empty. This is NOT «no engine» and NOT «no specification».
    #[error("execution spec names no program: `program` is blank, so there is nothing to launch")]
    EmptyProgram,
    /// The engine is not listed in the registry. The name is specified; default permissions do not exist.
    #[error("engine `{engine}` is not allowed: registry holds {known:?}")]
    UnknownProfile {
        /// The name of the rejected engine.
        engine: String,
        /// What was actually permitted in this registry.
        known: Vec<String>,
    },
}

/// The selected profile along with its specification — what is saved in Run. Profile
/// Captured HERE at the moment of permission: reading does not recount it from the registry, otherwise
/// Evidence would show today's registry, not the profile used for launching.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedExecution {
    spec: ExecutionSpec,
    profile: EngineProfile,
}

impl ResolvedExecution {
    /// Specification that was allowed.
    pub fn spec(&self) -> &ExecutionSpec {
        &self.spec
    }

    /// Profile, which will be used for the run. Captured at resolution, not computed at reading.
    pub fn profile(&self) -> &EngineProfile {
        &self.profile
    }

    /// Run program — the only source: field `program` of the specification.
    pub fn program(&self) -> &str {
        &self.spec.program
    }

    /// Engine identifier of the allowed profile.
    pub fn engine(&self) -> &'static str {
        self.profile.engine()
    }

    /// Snapshot for writing in Run: owning lines, so that the write does not depend on the registry in
    /// reading moment. Collected from already approved values, not from repeated search.
    pub fn run_entry(&self) -> RunExecution {
        RunExecution {
            program: self.spec.program.clone(),
            engine: self.profile.engine().to_owned(),
            args: self
                .profile
                .args()
                .iter()
                .map(|arg| (*arg).to_owned())
                .collect(),
        }
    }
}

/// Allow run: choose profile by specification — or refuse UNTIL run. Order
/// checks proceed from «no data» to «data is wrong»: first absence of specification, then
/// empty program, then unknown engine. Each state stops with its
/// variant, and until `run_once` and the creation of a sandbox is not a matter that goes further — this function has no way
/// to launch a process, she has neither `Command`, nor a sandbox.
pub fn resolve(
    spec: Option<&ExecutionSpec>,
    registry: &EngineRegistry,
) -> Result<ResolvedExecution, ExecutionRefusal> {
    // Absence of data — not an empty line and not a default engine: your own variant.
    let spec = spec.ok_or(ExecutionRefusal::Absent)?;
    if spec.program.trim().is_empty() {
        return Err(ExecutionRefusal::EmptyProgram);
    }
    // The registry solves the issue of access: if there is no engine in it — refuse, not 'take something'.
    let profile = registry
        .find(&spec.engine)
        .ok_or_else(|| ExecutionRefusal::UnknownProfile {
            engine: spec.engine.clone(),
            known: registry.engines(),
        })?;
    Ok(ResolvedExecution {
        spec: spec.clone(),
        profile: *profile,
    })
}
