//! # Session identity: working directory, explicit toolset, limit, identifier
//!
//! Subagent should not know more than parent. Entrance check is cheap, and its absence
//! is expensive: extended subagent reads what the parent is not allowed to read, and this is not
//! escalated to the next incident.
//!
//! Toolset here is a LIST, not a prohibition. "Allowed if not prohibited" in the description
//! sessions cannot be expressed: the engine has no place where this list could grow unnoticed.
//! From here, the complete refusal and the prohibition of truncation — both things are needed for one: to shorten
//! The set could not be accepted as a successful launch with other rights.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use thiserror::Error;

/// Codemode is not built into the Pi core, but is enabled by enumeration
/// (`docs/PI_1_0_2_PROBE.md`, subpoint a), therefore «included by default» cannot be. Name
/// The constant: check "is it in the set" must search exactly the same thing,
/// as the prohibition to include.
pub const CODEMODE: &str = "codemode";

/// Refusal on the boundary of rights. Options do not merge: "subagent requested more", "set lost
/// tail", "codemode connected itself" and "source of call not recognized" are fixed differently,
/// and silent merging would have given "no data" as a refusal.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum IdentityError {
    /// Codemode is listed among the session tools. It cannot be present at all.
    #[error("`{tool}` is not available in a managed session: it is enabled by listing, never by default")]
    CodemodeInSet { tool: String },
    /// Codemode appeared on its own — through MCP, already after loading the configuration. Its absence
    /// in the startup set is not proof of anything.
    #[error("codemode attached after the configuration load via {via}: an unverified `off` is an unverified `on`")]
    CodemodeAttached { via: &'static str },
    /// The shutdown was not checked after loading the configuration. This is an absence of data, not
    /// «shut down»: the flag for starting is not proof of anything.
    #[error("codemode was never verified after the configuration load: `off` by launch flag proves nothing")]
    CodemodeUnverified,
    /// Identifier is empty. "Someone worked without a name" cannot be distinguished from "did not work" during parsing
    /// "Nobody", but is restored by identifier, who worked with what rights.
    #[error("session id is blank: without it nobody can be reconstructed as the worker")]
    Unnamed,
    /// The promised number of tools did not match the delivered. Truncation is prohibited: quiet
    /// trim appears as a successful launch with other rights.
    #[error("tool set was truncated: {promised} promised, {given} distinct given")]
    Truncated { promised: usize, given: usize },
    /// Request is broader than the parent. It is rejected in full: partial issuance would turn the refusal into
    /// leak of the remaining set.
    #[error("subagent asked for tools its parent does not hold: {absent:?} out of {requested:?}")]
    Escalation {
        requested: Vec<String>,
        absent: Vec<String>,
    },
    /// The tool is not in the set. Not 'prohibited' — it is unavailable: the list is exhaustive.
    #[error("`{tool}` is not in the tool set {held:?}: absence is the default, not permission")]
    NoSuchTool { tool: String, held: Vec<String> },
    /// The source of the call is marked, but not recognized. A silent 'so it's a nested call' would have revealed that
    /// the call is nested rather than direct.
    #[error("call source is unrecognised: `parentToolCallId` = {parent_tool_call_id:?} identifies no parent")]
    UnrecognisedSource { parent_tool_call_id: String },
    /// The path moved out of the working directory after normalization `..`.
    #[error(
        "`{path}` leaves the working directory `{root}`: refused before it reaches the engine"
    )]
    Outside { root: PathBuf, path: PathBuf },
}

/// An explicit set of tools. Not 'list of prohibited', but an exhaustive list of what
/// EXIST: no tools in the list — it is unavailable, and "default is allowed if not
/// It is prohibited here to express something that cannot be expressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolSet(Vec<String>);

impl ToolSet {
    /// List whose promise equals length: someone has already decided how many tools will be there.
    pub fn listed(tools: &[&str]) -> Result<Self, IdentityError> {
        Self::exactly(tools.len(), tools)
    }

    /// List with PROMISED number of tools. Discrepancy is refusal, not a shortened list:
    /// trimmed set is indistinguishable from a successful launch with other rights, and to fix it
    /// The promise of two places for one tool is not fulfilled, as the silent deduplication would have provided a set with
    /// rights that were not requested.
    /// The backtracking is not allowed.
    pub fn exactly(promised: usize, tools: &[&str]) -> Result<Self, IdentityError> {
        let names: Vec<String> = tools.iter().map(|t| (*t).to_owned()).collect();
        let given = names
            .iter()
            .enumerate()
            .filter(|(at, t)| !names[..*at].contains(t))
            .count();
        if given != promised {
            return Err(IdentityError::Truncated { promised, given });
        }
        if names.iter().any(|t| t == CODEMODE) {
            return Err(IdentityError::CodemodeInSet {
                tool: CODEMODE.to_owned(),
            });
        }
        Ok(Self(names))
    }

    /// Is there a tool. A "no" answer means "unavailable," not "prohibited": list
    /// There are no prohibitions here and there can't be any.
    pub fn holds(&self, tool: &str) -> bool {
        self.0.iter().any(|t| t == tool)
    }

    /// The list is complete in the order it will be sent to the engine.
    pub fn names(&self) -> &[String] {
        &self.0
    }
}

/// Granting subagent rights to subagent: either FULL SET, or refusal. Partial granting is not allowed.
/// cannot be — intersection with parent set here is not computed at all, and the
/// truncated list is not returned. Truncated by parent set is exactly this
/// leak of remainder, therefore refusal is named as entirely responsible.
pub fn grant(parent: &ToolSet, request: &[&str]) -> Result<ToolSet, IdentityError> {
    let asked = ToolSet::listed(request)?;
    let absent: Vec<String> = asked
        .names()
        .iter()
        .filter(|t| !parent.holds(t))
        .cloned()
        .collect();
    if absent.is_empty() {
        Ok(asked)
    } else {
        Err(IdentityError::Escalation {
            requested: asked.names().to_vec(),
            absent,
        })
    }
}

/// Source of call. Probe Pi 1.0.2 (subpoint a) measured: nested calls pass through the same
/// hooks `tool_call` and are marked by the field `parentToolCallId`. This means direct and nested
/// they differ on entry, not through different checks: origin does not grant rights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallSource {
    /// The field is not set: the call was made by the session itself.
    Direct,
    /// The field is set: the call was made by another tool. The identifier is required — empty
    /// is not recognized, and the silent 'means direct' would erase the difference between calls.
    Nested { parent_tool_call_id: String },
}

/// State codemode AFTER loading configuration. Three states instead of a flag — because
/// "disabled by flag" does not prove "disabled": codemode is connected itself through
/// MCP, and unverified disable is equal to unverified enable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodemodeState {
    /// Verified after loading configuration: tool is not present. The variant is named by WHAT
    /// is set, so "disabled" cannot be written without proof.
    AbsentAfterConfigLoad,
    /// Self-connected. The culprit is named, otherwise 'self-connected' and 'not checked' would have coincided.
    Attached { via: &'static str },
    /// Not checked. Lack of data is not a solution (Law 6).
    Unverified,
}

/// Session description — exactly four things: working directory, toolset, time limit,
/// identifier. Nothing more is passed to the engine, so the secret is in the agent's environment
/// nowhere to fit: fields are closed, one constructor, and exactly four parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionDescription {
    work: PathBuf,
    tools: ToolSet,
    limit: Duration,
    id: String,
}

impl SessionDescription {
    /// Collects description and denies DO reading FS: denial due to session composition should not be
    /// Depends on whether the catalog is on the disk. Order of denials - by severity: first
    /// what makes the session meaningless (codemode), then what makes it unreadable
    /// (empty identifier).
    pub fn new(
        id: &str,
        work: &Path,
        tools: ToolSet,
        limit: Duration,
        codemode: CodemodeState,
    ) -> Result<Self, IdentityError> {
        match codemode {
            CodemodeState::AbsentAfterConfigLoad => {}
            CodemodeState::Attached { via } => return Err(IdentityError::CodemodeAttached { via }),
            CodemodeState::Unverified => return Err(IdentityError::CodemodeUnverified),
        }
        let id = id.trim();
        if id.is_empty() {
            return Err(IdentityError::Unnamed);
        }
        Ok(Self {
            work: work.to_owned(),
            tools,
            limit,
            id: id.to_owned(),
        })
    }

    /// Working catalog: exactly it leaves the engine, and it comes from the description, not from
    /// the process's environment.
    pub fn cwd(&self) -> &Path {
        &self.work
    }

    /// Session toolset — comprehensive.
    pub fn tools(&self) -> &ToolSet {
        &self.tools
    }

    /// Time limit from description. Execution budget considers the invoking (`m5::EngineAdapter`),
    /// And substitution of one for another would make two different incidents one.
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// Identifier: by it, the user who worked with what rights is restored.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Log line. The identifier is mandatory here for the same reason as in the report:
    /// Record without it cannot be distinguished from «no session» upon parsing.
    pub fn journal_line(&self, event: &str) -> String {
        let tools = self.tools.names().join(",");
        format!("session={} event={} tools={}", self.id, event, tools)
    }

    /// Session report: identifier, catalog, limit and list of tools — that is, everything
    /// Complete description. Built here, not by the caller: the caller's identifier is to be forgotten
    /// Maybe the forgotten is indistinguishable from 'no one worked'.
    pub fn report(&self) -> String {
        format!(
            "session={} cwd={} limit={:?} tools={}",
            self.id,
            self.work.display(),
            self.limit,
            self.tools.names().join(","),
        )
    }

    /// The path that can be passed to the engine. Leaving the working catalog is prohibited, and checking
    /// Lexical: `canonicalize` Would have fallen another non-existent path, but to solve 'by'
    /// The existence cannot be — then the boundary would be lying exactly where it is dangerous.
    pub fn inside<'p>(&self, path: &'p Path) -> Result<&'p Path, IdentityError> {
        let root = lexical(&self.work);
        let asked = lexical(path);
        if asked.starts_with(&root) {
            Ok(path)
        } else {
            Err(IdentityError::Outside { root, path: asked })
        }
    }

    /// Policy check on the RAW field `parentToolCallId` from hook `tool_call`. One entrance and
    /// for direct, and for nested call: the nested one goes through it again, with ORIGINAL
    /// rights, and does not inherit anything — therefore here only a requirement can be stricter
    /// «source recognized», not the check itself. The solution is the same, and the difference is visible in
    /// the single field `source`.
    pub fn adjudicate(
        &self,
        tool: &str,
        parent_tool_call_id: Option<&str>,
    ) -> Result<Adjudication, IdentityError> {
        let source = CallSource::of(parent_tool_call_id)?;
        if !self.tools.holds(tool) {
            return Err(IdentityError::NoSuchTool {
                tool: tool.to_owned(),
                held: self.tools.names().to_vec(),
            });
        }
        Ok(Adjudication {
            session: self.id.clone(),
            tool: tool.to_owned(),
            source,
        })
    }
}

impl CallSource {
    /// The source is recognized from the field coming from outside, so it can be garbage. An empty
    /// source identifier — this is NOT a direct call: the source is not recognized, and a quiet «no
    /// means without a parent» would erase the difference for which the field is marked.
    pub fn of(parent_tool_call_id: Option<&str>) -> Result<Self, IdentityError> {
        match parent_tool_call_id {
            None => Ok(Self::Direct),
            Some(id) if id.trim().is_empty() => Err(IdentityError::UnrecognisedSource {
                parent_tool_call_id: id.to_owned(),
            }),
            Some(id) => Ok(Self::Nested {
                parent_tool_call_id: id.to_owned(),
            }),
        }
    }
}

/// Decision on invocation. Origin is recorded, but it is not converted to rights: it is needed for
/// analysis ("from where did the invocation come"), not for resolution ("I know from where - can").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Adjudication {
    /// Session whose rights were checked.
    pub session: String,
    /// Tool that is permitted.
    pub tool: String,
    /// From where did the invocation come - as in `SessionDescription::adjudicate`.
    pub source: CallSource,
}

/// Lexical normalization: `..` and `.` Hands spread, without FS. Upward for `/` not
/// We are ascending: nothing to give. Separate from `sandbox_bwrap::normalize` — that is private, and
/// That file is outside of this packet; the idea is not duplicated, six lines of arithmetic are duplicated.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}
