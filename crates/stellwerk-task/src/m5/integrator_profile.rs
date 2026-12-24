//! # Integrator profile: foreign secret is unreadable, but not «not printed»
//!
//! Incident repeated twice: the managing agent read the global config with active
//! Keys and printed them in the report. The working agent was limited by the sandbox, the manager — no,
//! and the physical limit did not exist. The rule 'do not print secrets' protects the output, and
//! the incident was in READING: the path to the value remained, and the printer could be any.
//!
//! Here ends exactly the reading, and by three independent means. The first — the list of visible
//! paths, defined in the CODE: the profile, compiled from the environment, would be different in each terminal,
//! and "the secret agent did not see" would become a claim about a specific run. The second — information about
//! models of type `{id, limits, caps}`, where fields, in which the key could be placed, are not even: none
//! "we don't put it", but "no field", and therefore `Debug` is issued without qualification. Third — path to
//! models which remain `m5::secrets::TokenProxy`: it substitutes the value in the header itself
//! and releases the response body outside, but `Token` does not even `Display`.
//!
//! Sandbox profile does not build: roots are released, but `bwrap` collecting provocative
//! (`m5::sandbox_bwrap` — configuration of the entire goal). Otherwise, the sandbox window and catalog
//! temporary files would have gone here and dispersed with what the agent actually runs.

use std::path::{Component, Path, PathBuf};

use thiserror::Error;

use crate::m5::session_identity::{IdentityError, ToolSet};

/// System catalogs, visible to the integrator for reading. LIST, not 'everything except prohibited':
/// list of prohibitions leaves into a variable added later, and the profile would change from run to
/// launch together with it. Exactly as much as needed TO LAUNCH the program: `/etc`, `$HOME`,
/// `/run` and `/var` These are not included, but specifically here are the global configs, due to which this
/// profile and is written.
const SYSTEM_ROOTS: [&str; 4] = ["/usr", "/bin", "/lib", "/lib64"];

/// Integrator tools — a complete list, as `session_identity::ToolSet` at
/// subagent: not in the list — unavailable. There is no tool that reads foreign configs, and
/// «read config» is not expressed by the word «default».
const INTEGRATOR_TOOLS: [&str; 4] = ["task_read", "task_write", "task_run", "task_report"];

/// Configurations to which the integrator should not have access. NAMES, not contents: the module does not open and does not print, but enumeration is needed to check that 'profile is closed'
/// Configurations to which the integrator should not have access. NAMES, not contents: the module does not open and does not print, but enumeration is needed to check that 'profile is closed'
/// List, not the absence of a line in the code.
pub const FOREIGN_CONFIGS: [&str; 3] = [
    "/etc/stellwerk/integrator.json",
    "/home/integrator/.config/agent/auth.json",
    "/run/stellwerk/proxy.env",
];

/// Profile refusal. The options do not merge: «path outside the profile», «field outside the list», «fields are not present», «field is duplicated» and «line is not parsed» are corrected differently, and silent merging would have been
/// «field is duplicated» and «line is not parsed» are corrected differently, and silent merging would have been
/// «no data» as a form of refusal (law 6).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProfileError {
    /// Path is not under the profile root. This is a reading boundary, not an output: the door is missing, and
    /// so «we did not output anything» even does not need to be used.
    #[error(
        "`{path}` is outside the integrator profile {roots:?}: the integrator has no path to it"
    )]
    OutsideProfile { roots: Vec<PathBuf>, path: PathBuf },
    /// The name of the catalog field is outside the closed list of model information. In the refusal - only the NAME: the
    /// line would have contained a value, and the refusal would have been the channel that is closed.
    #[error("catalog field `{field}` is not one of `id`, `limits`, `caps`: a credential has no field to land in")]
    UnlistedField { field: String },
    /// Field repeated: two claims about the same name, and 'took the last' erased the difference between them.
    /// Silently.
    #[error("catalog field `{field}` is stated twice: two claims, one name")]
    RepeatedField { field: &'static str },
    /// No mandatory field. Absence of data, not a default empty value.
    #[error("catalog has no `{field}`: an absent field is not an empty value")]
    AbsentField { field: &'static str },
    /// Catalog line not visible `field=value`. Line not repeated in refusal — by the same
    /// reason, that and the value of the field.
    #[error("catalog entry is not `field=value`; the entry is never echoed")]
    Malformed,
    /// The integrator's toolset is not being built. The list is defined as a constant, so this
    /// is a code change, not a launch configuration, and a refusal should not silently become an empty set.
    #[error("integrator tool set is unusable: {source}")]
    ToolSet {
        #[from]
        source: IdentityError,
    },
}

/// Integrator profile: working directory, system roots and toolset — three fields, and
/// all three are known before the launch. No paths, no environment is accepted by the constructor, so the profile
/// Cannot expand or shrink without modifying the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegratorProfile {
    work: PathBuf,
    system: Vec<PathBuf>,
    tools: ToolSet,
}

impl IntegratorProfile {
    /// Minimum: working directory — and that's all. The error is propagated, not suppressed: list
    /// is set by a module constant, and 'tool-free profile' would look like a successful build.
    pub fn minimal(work: &Path) -> Result<Self, ProfileError> {
        Ok(Self {
            work: work.to_owned(),
            system: SYSTEM_ROOTS.iter().map(PathBuf::from).collect(),
            tools: ToolSet::listed(&INTEGRATOR_TOOLS)?,
        })
    }

    /// The integrator's working directory is the only writable one.
    pub fn work(&self) -> &Path {
        &self.work
    }

    /// System directories for reading. They put in `Sandbox::read_only` the caller.
    pub fn system_roots(&self) -> &[PathBuf] {
        &self.system
    }

    /// Tools set — comprehensive, as it is checked `session_identity`.
    pub fn tools(&self) -> &ToolSet {
        &self.tools
    }

    /// Everything the integrator sees: working directory and system roots.
    pub fn roots(&self) -> Vec<PathBuf> {
        let mut all = Vec::with_capacity(self.system.len() + 1);
        all.push(self.work.clone());
        all.extend(self.system.iter().cloned());
        all
    }

    /// The only door for the agent to the file: path outside the profile is not allowed. Lexical check —
    /// `canonicalize` it would have fallen for a non-existing path, but it cannot solve «by existence»,
    /// then the boundary would lie exactly where it is dangerous. Up to `/` we do not go up: there is nothing to give.
    pub fn admits<'p>(&self, path: &'p Path) -> Result<&'p Path, ProfileError> {
        let asked = lexical(path);
        let roots = self.roots();
        if roots.iter().any(|root| asked.starts_with(root)) {
            Ok(path)
        } else {
            Err(ProfileError::OutsideProfile { roots, path: asked })
        }
    }
}

/// Model information — exactly `{id, limits, caps}`. Fields that could hold a key, in
/// structure do not exist, so the secret has nowhere to go: not 'we don't put it there', but 'there are no fields'.
/// Values carry the names of constraints and possibilities, not their parsing — parsing remains
/// invoking, otherwise the field would have to hold what is parsed in the type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFacts {
    /// Model identifier as it knows the catalog.
    pub id: String,
    /// Request constraints.
    pub limits: Vec<String>,
    /// Declared capabilities.
    pub caps: Vec<String>,
}

impl ModelFacts {
    /// Catalog line type `field=value;…`. List of fields CLOSED, not «known readable», 'the rest we skip': skipping is that path, by which
    /// the rest we skip: skipping is that path, by which `api_key=` reaches the agent in the form of «we simply did not unpack it».
    /// List of values separated by commas. An empty cell is skipped, and it does not become an empty name:
    pub fn parse(line: &str) -> Result<Self, ProfileError> {
        let mut id: Option<String> = None;
        let mut limits: Vec<String> = Vec::new();
        let mut caps: Vec<String> = Vec::new();
        for entry in line.split(';').map(str::trim).filter(|e| !e.is_empty()) {
            let (field, value) = entry.split_once('=').ok_or(ProfileError::Malformed)?;
            let (field, value) = (field.trim(), value.trim());
            match field {
                "id" if id.is_none() => id = Some(value.to_owned()),
                "id" => return Err(ProfileError::RepeatedField { field: "id" }),
                "limits" => push_list(&mut limits, value),
                "caps" => push_list(&mut caps, value),
                other => {
                    return Err(ProfileError::UnlistedField {
                        field: other.to_owned(),
                    })
                }
            }
        }
        let id = id.ok_or(ProfileError::AbsentField { field: "id" })?;
        Ok(Self { id, limits, caps })
    }
}

/// List of values separated by commas. An empty cell is skipped, and it does not become an empty name:
/// `caps=chat,` — this is one possibility, not two, the second of which appears empty.
fn push_list(into: &mut Vec<String>, value: &str) {
    into.extend(
        value
            .split(',')
            .map(str::trim)
            .filter(|cell| !cell.is_empty())
            .map(str::to_owned),
    );
}

/// Lexical normalization: `..` and `.` unfolded by hands, without FS. This is THE FOURTH repetition
/// Six lines of arithmetic after `sandbox_bwrap::normalize`, `session_identity::lexical` and
/// `secrets::lexical`: all three are private, and `files_allowed` the packet doesn't allow them to be touched.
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
