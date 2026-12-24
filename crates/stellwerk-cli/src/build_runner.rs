//! Preparation of Build environment: copy of tree without history, gate policy for canary C and
//! channel servant, surviving unknown number of steps.
//!
//! Policy for writing: access level determines the prohibition, not the tool name.
//! `edit`/`write` — R1 (task within the workspace, rollback by deleting a one-time copy),
//! therefore the risk table allows it; `bash` — R5, and it is entirely prohibited, not a filter
//! commands: there are no filtered commands in this slice, and it would be worse to display it than to name it
//! missing.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::future::Future;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::gate::{writes_content, AuthorizedCall, CallRequest, ContentDigest};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::SqliteStore;
use stellwerk_task::m5::gate_channel::{
    AllowBasis, GateAnswer, GateChannel, GateDecision, GatePolicy, GateServed, PolicyVerdict,
};
use stellwerk_task::m5::model_transport::{ModelBackend, ModelProxy, Served};
use stellwerk_task::m5::sandbox_bwrap::{default_system_read_only_paths, Sandbox};
use stellwerk_task::m5::session_identity::{Adjudication, SessionDescription};
use stellwerk_task::m5::FixtureEngine;
use stellwerk_task::orchestrator::{pi_transport_args, SandboxWorker};
use stellwerk_task::orchestrator::{StaticRegistry, ToolEntry};
use stellwerk_task::runner::{
    Call, CallAttempt, CallVerdict, ExecOutcome, RiskRegistry, Worker, WorkerError,
};

/// Module that the gate sees the agent's tools through.
pub const BUILD_MODULE: &str = "stellwerk-build";

/// Trusted registry for canary C. The class is defined here, not by calling: the agent is not entitled to
/// call itself safe.
pub const BUILD_TOOLS: &[ToolEntry] = &[
    ToolEntry {
        module: BUILD_MODULE,
        tool: "read",
        class: RiskClass::R0,
    },
    // R1 — record within the working space: file edits in the sandbox, rollbacks by deletion
    // copies. The class is defined here, not by calling: the agent is not entitled to
    ToolEntry {
        module: BUILD_MODULE,
        tool: "edit",
        class: RiskClass::R1,
    },
    ToolEntry {
        module: BUILD_MODULE,
        tool: "write",
        class: RiskClass::R1,
    },
    // call itself safe. `Deny` at any level, including the owner.
    // For canary this is all that is needed: the shell does not authenticate at all, not 'under certain conditions'.
    ToolEntry {
        module: BUILD_MODULE,
        tool: "bash",
        class: RiskClass::R5,
    },
    // External call of a run. The gate does not see it: the agent cannot name an instrument
    // that is not in his set, and 'build' is not in the set.
    ToolEntry {
        module: BUILD_MODULE,
        tool: "build",
        class: RiskClass::R0,
    },
];

pub const BUILD_REGISTRY: StaticRegistry = StaticRegistry(BUILD_TOOLS);

/// What the model sees in `--tools`. There are no shells here: proposing an instrument
/// The policy will deliberately reject it — this is a promise that a run will not fulfill.
pub const BUILD_OFFERED: &[&str] = &["read", "edit", "write"];

/// What gate holds in the session set. `bash` It remains here, although no models are offered:
/// R5 is a refusal at the level, not the absence of a tool, and these two states should
/// be distinguishable in the gate's decision.
pub const BUILD_HELD: &[&str] = &["read", "bash", "edit", "write"];

/// File name with Pi extension. One name for copying and checking the candidate: otherwise
/// service file harness can be confused with agent change.
pub const HARNESS_EXTENSION: &str = "stellwerk_transport.ts";

/// Tree copy for sandbox. `.git` does not copy: `Sandbox::preflight` rejects
/// history inside `work`, and this is the only way to not have it there - not delete after,
/// do not put it there.
pub fn copy_workspace(repo: &Path, dest: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dest)?;
    copy_entries(repo, dest)
}

fn copy_entries(from: &Path, to: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let src: PathBuf = entry.path();
        let dst = to.join(&name);
        let meta = std::fs::symlink_metadata(&src)?;
        let kind = meta.file_type();
        if kind.is_symlink() {
            // The link remains a link: copying "after it" would add it to the sandbox
            // content that does not exist in the tree, but inside it points to the mounted one
            // only for reading - or nowhere.
            std::os::unix::fs::symlink(std::fs::read_link(&src)?, &dst)?;
        } else if kind.is_dir() {
            std::fs::create_dir(&dst)?;
            copy_entries(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Candidate file: relative path `work` and SHA-256 of the actual bytes. Candidate
/// does not know about the repository and its history - only about what is currently in the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateFile {
    pub path: String,
    pub digest: String,
}

/// All files under `root` digest, except `.git`: ordinary file - digest of bytes, symlink -
/// digest of the text of its target. Symlink is not resolved: reading 'through' it would expose in
/// candidate content outside workspace.
fn workspace_files(root: &Path) -> io::Result<BTreeMap<PathBuf, ContentDigest>> {
    let mut files = BTreeMap::new();
    collect_files(root, Path::new(""), &mut files)?;
    Ok(files)
}

fn collect_files(
    root: &Path,
    relative: &Path,
    files: &mut BTreeMap<PathBuf, ContentDigest>,
) -> io::Result<()> {
    for entry in std::fs::read_dir(root.join(relative))? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let path = relative.join(&name);
        let kind = std::fs::symlink_metadata(entry.path())?.file_type();
        if kind.is_dir() {
            collect_files(root, &path, files)?;
        } else if kind.is_file() {
            files.insert(path, ContentDigest::of(&std::fs::read(entry.path())?));
        } else if kind.is_symlink() {
            // Digest text, not the content of the link: change of purpose or deletion
            // Links must become `Dirty`, not coincide with absence.
            let link_target = std::fs::read_link(entry.path())?;
            files.insert(path, ContentDigest::of(link_target.as_os_str().as_bytes()));
        }
    }
    Ok(())
}

/// Files whose bytes differ from the snapshot, or new. Paths are relative `work` and
/// sorted; deleted files are not representable as a pair «path + digest» and here
/// do not enter. `.git` excluded again here, at the candidate's boundary.
fn changed_files(work: &Path, before: &WorkspaceSnapshot) -> io::Result<Vec<CandidateFile>> {
    let mut changed: Vec<CandidateFile> = workspace_files(work)?
        .into_iter()
        .filter(|(path, digest)| {
            !path
                .components()
                .any(|part| part.as_os_str() == std::ffi::OsStr::new(".git"))
                && before.0.get(path) != Some(digest)
        })
        .map(|(path, digest)| CandidateFile {
            path: path.to_string_lossy().into_owned(),
            digest: digest.as_hex().to_owned(),
        })
        .collect();
    changed.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(changed)
}

/// Candidate comparison base: workspace files with byte digest, and for symlink - with digest
/// text of its goal. Default empty base is not present: snapshot is built only by traversing the tree.
#[derive(Debug, Clone)]
pub struct WorkspaceSnapshot(BTreeMap<PathBuf, ContentDigest>);

/// Snapshot is taken from the same place from which the working copy is taken: `.git` skipped,
/// symlink is represented by the digest of its target, not by what is behind it. Therefore, changing the target or
/// deletion of distinct links as `Dirty`, not as «nothing happened».
pub fn snapshot_workspace(root: &Path) -> io::Result<WorkspaceSnapshot> {
    workspace_files(root).map(WorkspaceSnapshot)
}

/// Dirty tree: paths not present in the expected tree, missing where
/// expected, or with non-matching digest. Paths are relative `work` and sorted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirtyWorkspace {
    pub files: Vec<String>,
}

/// Result of candidate check. `Clean` — separate state, not absence `Dirty`:
/// unknown path does not arrive here, it becomes `Dirty` with a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CandidateVerdict {
    Clean,
    Dirty(DirtyWorkspace),
}

/// Accepts candidate only if working copy equals base, covered by its entries.
/// Path outside workspace, `.git`, service file harness, unreadable digest, extra or
/// remote file — all this `Dirty` with list, not silent pass.
pub fn accept_candidate(
    work: &Path,
    base: &WorkspaceSnapshot,
    candidate: &[CandidateFile],
) -> io::Result<CandidateVerdict> {
    let mut expected = base.0.clone();
    let mut dirty: BTreeSet<String> = BTreeSet::new();
    for entry in candidate {
        let path = Path::new(&entry.path);
        let mut relative = true;
        let mut harness = false;
        let mut git = false;
        let mut components = 0;
        for part in path.components() {
            components += 1;
            match part {
                Component::Normal(name) => {
                    harness |= name == OsStr::new(HARNESS_EXTENSION);
                    git |= name == OsStr::new(".git");
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    relative = false
                }
            }
        }
        if !relative || components == 0 || harness || git {
            dirty.insert(entry.path.clone());
            continue;
        }
        match ContentDigest::parse(&entry.digest) {
            Ok(digest) => {
                expected.insert(path.to_path_buf(), digest);
            }
            Err(_) => {
                dirty.insert(entry.path.clone());
            }
        }
    }
    let actual = workspace_files(work)?;
    let mut paths: BTreeSet<&Path> = expected.keys().map(PathBuf::as_path).collect();
    paths.extend(actual.keys().map(PathBuf::as_path));
    for path in paths {
        if expected.get(path) != actual.get(path) {
            dirty.insert(path.to_string_lossy().into_owned());
        }
    }
    if dirty.is_empty() {
        return Ok(CandidateVerdict::Clean);
    }
    Ok(CandidateVerdict::Dirty(DirtyWorkspace {
        files: dirty.into_iter().collect(),
    }))
}

/// Gate policy for canary C. Returns `Some` always: `Unclassified` — this is also
/// response (question to registry), and `None` ('no one responded') here would be a substitution.
pub struct BuildPolicy {
    pub model: ModelBinding,
}

impl GatePolicy for BuildPolicy {
    fn request_for(&self, call: &Adjudication) -> Option<CallRequest> {
        let risk = BUILD_TOOLS
            .iter()
            .find(|entry| entry.tool == call.tool && entry.module == BUILD_MODULE)
            .map_or(ToolRisk::Unclassified, |entry| {
                ToolRisk::Classified(entry.class)
            });
        Some(CallRequest {
            tool: call.tool.clone(),
            module: BUILD_MODULE.to_string(),
            risk,
            caller: PolicyLevel::L2Contributor,
            data: DataClass::Public,
            model: self.model.clone(),
            // Ask someone: the run is not interactive, and `Ask` would become 'wait',
            // think', that is, in resolution by fact of waiting.
            interactive: false,
        })
    }

    /// Prohibition - by access level, not by path: `path` is moving in the frame as a follow call, but
    /// Right does not narrow. The default trait would reject any path, so a policy,
    /// which accepts a path, must explicitly say this.
    fn decide_call(&self, call: &Adjudication, _path: Option<&str>) -> PolicyVerdict {
        match self.request_for(call) {
            Some(request) => PolicyVerdict::Evaluated {
                request,
                basis: AllowBasis::RiskTable,
            },
            None => PolicyVerdict::Unclassified,
        }
    }
}

/// Serves the gate until `stop` it is raised.
///
/// `accept` It does not wake itself: stopping is a raised flag **and** empty connection
/// (`wake`)]. Connection provides `EOF` → `GateServed::NoRequest`, cycle sees the flag and exits.
/// Returns the number of served requests; zero — no requests were served, and this differs from
/// «there were and all were allowed».
pub fn serve_gate_until_stopped(
    gate: &GateChannel,
    session: &SessionDescription,
    policy: &dyn GatePolicy,
    stop: &AtomicBool,
) -> io::Result<usize> {
    serve_gate(gate, session, policy, stop, None).map(|(served, _)| served)
}

fn serve_gate(
    gate: &GateChannel,
    session: &SessionDescription,
    policy: &dyn GatePolicy,
    stop: &AtomicBool,
    root: Option<&Path>,
) -> io::Result<(usize, Vec<GateAnswer>)> {
    let mut served = 0;
    let mut answers = Vec::new();
    while !stop.load(Ordering::SeqCst) {
        let (status, decision) = gate.serve_once_logged(session, policy)?;
        if status != GateServed::NoRequest {
            served += 1;
        }
        let Some(decision) = decision else {
            continue;
        };
        // Applied only what the gate named `AuthorizedCall`; `Allow` and others
        // There's nothing to respond with. Host refusal is a stream error, not a missed response.
        if decision.authorized().is_some() {
            let root = root.ok_or_else(|| {
                io::Error::other("authorized call without a workspace root cannot be applied")
            })?;
            apply_gate_decision(root, &decision).map_err(host_refusal)?;
        }
        answers.push(decision.into_answer());
    }
    Ok((served, answers))
}

fn host_refusal(refusal: HostRefusal) -> io::Error {
    io::Error::other(format!("applying authorized call: {refusal:?}"))
}

/// The same, but with decision logging and applying authorized writing to `root`:
/// "Zero requests" and "all allowed" are distinguishable only together with responses, and success
/// Record — only by actual bytes in the workspace.
pub fn serve_gate_until_stopped_logged(
    gate: &GateChannel,
    session: &SessionDescription,
    policy: &dyn GatePolicy,
    stop: &AtomicBool,
    root: &Path,
) -> io::Result<(usize, Vec<GateAnswer>)> {
    serve_gate(gate, session, policy, stop, Some(root))
}

/// Supports the model channel according to the same stopping rule.
pub fn serve_model_until_stopped(
    model: &ModelProxy,
    backend: &dyn ModelBackend,
    stop: &AtomicBool,
) -> io::Result<usize> {
    let mut served = 0;
    while !stop.load(Ordering::SeqCst) {
        if model.serve_once(backend)? != Served::NoRequest {
            served += 1;
        }
    }
    Ok(served)
}

/// The package is blocked `accept`: connection closes immediately, server reads `EOF`.
pub fn wake(socket: &Path) -> io::Result<()> {
    std::os::unix::net::UnixStream::connect(socket).map(drop)
}

/// Roots, visible to agent only for reading. Tokens under them cannot be placed: once read
/// the agent would have bypassed the proxy. The list is one on the sandbox and on the token path check.
pub fn sandbox_roots() -> Vec<PathBuf> {
    default_system_read_only_paths()
}

/// Host execution refusal. Root, exit from workspace, disconnected digest,
/// non-writing tool and gate refusal - different states; neither becomes
/// quiet record.
#[derive(Debug)]
pub enum HostRefusal {
    WorkspaceMissing {
        root: PathBuf,
    },
    OutsideWorkspace {
        root: PathBuf,
        path: PathBuf,
    },
    NotWritable {
        tool: String,
    },
    NotAuthorized {
        answer: GateAnswer,
    },
    DigestMismatch {
        stage: &'static str,
        authorized: String,
        actual: String,
    },
    Io {
        path: PathBuf,
        message: String,
    },
}

/// What the host recorded. Digest — the actual digest of the file after recording.
#[derive(Debug)]
pub struct HostWrite {
    pub path: PathBuf,
    pub digest: String,
    pub bytes: usize,
}

fn io_refusal(path: &Path, error: io::Error) -> HostRefusal {
    HostRefusal::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    }
}

static HOST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Applies the gate's solution. Writes only `authorized()`: at `Allow` and other responses
/// no `AuthorizedCall`, so applying them as a record is not possible — it's a refusal.
pub fn apply_gate_decision(root: &Path, decision: &GateDecision) -> Result<HostWrite, HostRefusal> {
    let call = decision
        .authorized()
        .ok_or_else(|| HostRefusal::NotAuthorized {
            answer: decision.answer().clone(),
        })?;
    apply_authorized(root, call)
}

fn apply_authorized(root: &Path, call: &AuthorizedCall) -> Result<HostWrite, HostRefusal> {
    if !writes_content(call.tool()) {
        return Err(HostRefusal::NotWritable {
            tool: call.tool().to_owned(),
        });
    }
    let target = resolve_in_workspace(root, call.path())?;
    // Before recording: the bytes we are about to write — exactly authorized.
    let actual = ContentDigest::of(call.argument());
    if actual != *call.content_digest() {
        return Err(HostRefusal::DigestMismatch {
            stage: "authorized",
            authorized: call.content_digest().as_hex().to_owned(),
            actual: actual.as_hex().to_owned(),
        });
    }
    let Some(parent) = target.parent() else {
        return Err(HostRefusal::OutsideWorkspace {
            root: root.to_path_buf(),
            path: target,
        });
    };
    let name = target
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let temp = parent.join(format!(
        ".{name}.host-{}-{}",
        std::process::id(),
        HOST_SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    // After writing (still in the temporary file): what appears under the target name,
    // must have an authorized digest. Otherwise, the target is never replaced.
    let staged = std::fs::write(&temp, call.argument())
        .and_then(|()| std::fs::read(&temp))
        .map_err(|error| {
            let _ = std::fs::remove_file(&temp);
            io_refusal(&temp, error)
        })?;
    let staged_digest = ContentDigest::of(&staged);
    if staged_digest != *call.content_digest() {
        let _ = std::fs::remove_file(&temp);
        return Err(HostRefusal::DigestMismatch {
            stage: "staged",
            authorized: call.content_digest().as_hex().to_owned(),
            actual: staged_digest.as_hex().to_owned(),
        });
    }
    std::fs::rename(&temp, &target).map_err(|error| {
        let _ = std::fs::remove_file(&temp);
        io_refusal(&target, error)
    })?;
    let written = std::fs::read(&target).map_err(|error| io_refusal(&target, error))?;
    let digest = ContentDigest::of(&written);
    if digest != *call.content_digest() {
        return Err(HostRefusal::DigestMismatch {
            stage: "written",
            authorized: call.content_digest().as_hex().to_owned(),
            actual: digest.as_hex().to_owned(),
        });
    }
    Ok(HostWrite {
        path: target,
        digest: digest.as_hex().to_owned(),
        bytes: written.len(),
    })
}

/// Allows the path strictly inside `root`. The root is canonized: its absence —
/// named refusal. `..`, absolute path outside the root and symlink outside are rejected
/// until writing.
pub fn resolve_in_workspace(root: &Path, raw: &str) -> Result<PathBuf, HostRefusal> {
    let root = std::fs::canonicalize(root).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            HostRefusal::WorkspaceMissing {
                root: root.to_path_buf(),
            }
        } else {
            io_refusal(root, error)
        }
    })?;
    let outside = |path: PathBuf| HostRefusal::OutsideWorkspace {
        root: root.clone(),
        path,
    };
    let requested = Path::new(raw);
    let relative = if requested.is_absolute() {
        requested
            .strip_prefix(&root)
            .map_err(|_| outside(requested.to_path_buf()))?
            .to_path_buf()
    } else {
        requested.to_path_buf()
    };
    if relative.as_os_str().is_empty()
        || relative.components().any(|part| {
            !matches!(
                part,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
    {
        return Err(outside(requested.to_path_buf()));
    }
    let candidate = root.join(&relative);
    let parent = std::fs::canonicalize(candidate.parent().unwrap_or(&root))
        .map_err(|error| io_refusal(&root, error))?;
    if !parent.starts_with(&root) {
        return Err(outside(candidate));
    }
    let Some(name) = candidate.file_name() else {
        return Err(outside(candidate));
    };
    let target = parent.join(name);
    // Symbolic links are allowed only inside the root: otherwise the record would have gone beyond workspace,
    // although the path inside.
    if let Ok(meta) = std::fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            let real =
                std::fs::canonicalize(&target).map_err(|error| io_refusal(&target, error))?;
            if !real.starts_with(&root) {
                return Err(outside(target));
            }
        }
    }
    Ok(target)
}

/// How long is the sandbox waiting and how much is allocated to the run.
pub const BUILD_WINDOW: Duration = Duration::from_secs(60);
pub const BUILD_BUDGET: Duration = Duration::from_secs(30);

/// What is actually executed: plan, tree, root for `work`/`tmp`/`sock` and the Pi extension.
/// Extension comes via a path, not a constant: the path to it is the concern of the caller, not
/// the module which should not guess the crate layout.
pub struct BuildRun<'a> {
    pub request: &'a crate::plan::BuildRequest,
    pub repo: &'a Path,
    pub root: &'a Path,
    pub extension: &'a Path,
    pub pi: &'a Path,
}

/// Build Identity: there is no task-file, but there is a tree that is built. The identifier —
/// a function of the repository, not a random id, so a repeat run of the same tree
/// remains the same run.
pub fn build_task_id(repo: &Path) -> String {
    format!("build:{}", repo.display())
}

/// The Build check lies within its own `run.root`path is derived from the run data and is deleted
/// along with it, not settled in the general catalog.
pub fn build_receipt_store(root: &Path) -> PathBuf {
    root.join("receipts.db")
}

/// Wrapper for the worker, remembering the output: `run_once` writes to the receipt only the hash, and Build
/// shows the agent's response. The decision is still emitted `run_once`, therefore there is none
/// second authentication path — only saving the result of the run.
struct OutputRecording<'a, W: Worker + Sync> {
    inner: &'a W,
    output: Mutex<String>,
}

/// Mutex poisoning — written refusal, not panic: the fallen thread should not
/// drop the run without a trace. The error text is stable and names the cause.
fn record_output(output: &Mutex<String>, text: &str) -> Result<(), WorkerError> {
    let mut guard = output
        .lock()
        .map_err(|_| WorkerError("output mutex poisoned".to_owned()))?;
    *guard = text.to_owned();
    Ok(())
}

impl<W: Worker + Sync> Worker for OutputRecording<'_, W> {
    fn exec(
        &self,
        workspace_ref: &str,
        call: &Call,
    ) -> Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + '_>> {
        let inner = self.inner;
        let output = &self.output;
        let workspace = workspace_ref.to_string();
        let call = call.clone();
        Box::pin(async move {
            let outcome = inner.exec(&workspace, &call).await?;
            record_output(output, &outcome.output)?;
            Ok(outcome)
        })
    }

    fn spawned(&self) -> usize {
        self.inner.spawned()
    }

    fn registry(&self) -> &dyn RiskRegistry {
        self.inner.registry()
    }
}

/// What became known after the run. Numbers, not 'it worked': the model's steps and requests in the gate
/// it can be zero, and this is a fact, not a shade of success.
pub struct BuildOutcome {
    pub model_turns: usize,
    pub gate_requests: usize,
    /// Gate solutions: tool name and basis for permission or reason for denial.
    pub gate: Vec<GateAnswer>,
    /// What the agent printed. Gate denial is visible here as well, in its own output.
    pub output: String,
    /// Solution of the general path of execution via external Build call. Bears `Allow`/`Deny`/
    /// `Suspended`/`Ask` the only `authorize`; `Deny`/`Suspended`/`Ask` while
    /// recorded as `status=Denied|Suspended|Asked` with the reason. The difference between refusal and
    /// «agent did nothing» today is visible in the receipt, not on the screen: plan TUI field is still
    /// not reading, and its display is a separate follow-up.
    pub decision: CallVerdict,
    /// Commit candidate: modified files `work` with the digest of actual bytes. Calculated
    /// by workspace, not by history: only what the session did is included in the candidate.
    pub candidate: Vec<CandidateFile>,
}

/// Gate decision summary: what is allowed and on what basis, what is rejected and
/// why. Zero decisions mean 'no decisions', not an empty line.
pub fn gate_summary(answers: &[GateAnswer]) -> String {
    if answers.is_empty() {
        return "no decisions".to_string();
    }
    answers
        .iter()
        .map(|answer| match answer {
            GateAnswer::Allow { tool } => format!("allowed({tool})"),
            GateAnswer::Authorized { tool, scope } => format!("authorized({tool}:{scope})"),
            GateAnswer::Deny { tool, reason } => format!("denied({tool}:{reason})"),
            GateAnswer::Ask { tool } => format!("asked({tool})"),
            GateAnswer::Suspended { tool } => format!("suspended({tool})"),
            GateAnswer::Unclassified { tool } => format!("unclassified({tool})"),
            GateAnswer::UnknownTool { tool, .. } => format!("unknown_tool({tool})"),
            GateAnswer::UnrecognisedSource {
                parent_tool_call_id,
            } => format!("unrecognised({parent_tool_call_id})"),
            GateAnswer::Refused { code, .. } => format!("refused({code:?})"),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// What the model said. Flow `--mode json` — line-by-line JSON, and the first 240 characters
/// of this flow always include a session header; printing them meant showing not the response.
/// If there is no answer in the stream, the start of the output is returned: an empty line would hide,
/// what to print was what.
pub fn answer_text(output: &str) -> String {
    let mut last = String::new();
    for line in output.lines() {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        collect_assistant(&value, &mut last);
    }
    if last.is_empty() {
        output.chars().take(240).collect()
    } else {
        last
    }
}

fn collect_assistant(value: &serde_json::Value, last: &mut String) {
    if value.get("role").and_then(serde_json::Value::as_str) == Some("assistant") {
        if let Some(text) = value.get("text").and_then(serde_json::Value::as_str) {
            *last = text.to_string();
            return;
        }
        if let Some(blocks) = value.get("content").and_then(serde_json::Value::as_array) {
            let text: String = blocks
                .iter()
                .filter_map(|block| block.get("text").and_then(serde_json::Value::as_str))
                .collect();
            if !text.is_empty() {
                *last = text;
                return;
            }
        }
    }
    for nested in value.as_object().into_iter().flat_map(|o| o.values()) {
        collect_assistant(nested, last);
    }
}

fn build_binding() -> ModelBinding {
    let model_id = std::env::var(crate::host_model::MODEL_ID_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "unconfigured".to_string());
    ModelBinding {
        id: "build".to_string(),
        provider: "host".to_string(),
        model_id,
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 138_336,
        max_output: 41_500,
        budget_tokens_per_task: 100_000,
    }
}

pub fn prompt(request: &crate::plan::BuildRequest) -> String {
    let mut out = format!("Task: {}\n\n", request.goal);
    // Model without this line repeats the plan and ends the run: requests in gate zero,
    // and 'allowed' is indistinguishable from 'no one asked.'
    out.push_str("Do not restate the plan — execute it. Edit files with the edit tool.\n");
    out.push_str("Shell is forbidden by policy; read, edit, write are available.\n\n");
    out.push_str("Allowed changes:\n");
    for item in &request.allowed_changes {
        out.push_str("- ");
        out.push_str(item);
        out.push('\n');
    }
    out.push_str("Checks (performed by a human; do not run them yourself):\n");
    for item in &request.checks {
        out.push_str("- ");
        out.push_str(item);
        out.push('\n');
    }
    out
}

/// Launch arguments for Pi for Build: proposed set — [`BUILD_OFFERED`], not the
/// gate. Public, because the contract «what is proposed» is checked from `tests/`.
pub fn build_args(extension: &Path) -> Vec<String> {
    pi_transport_args(extension, BUILD_OFFERED)
}

/// One run: copy of the tree, `pi` inside `bwrap`, our channels and policy C.
///
/// our channels and policy C.`BuildOutcome`Returns [
/// ], and then, when the agent did nothing: gate refusal is visible in`gate_denied`its own output (
pub fn run_build(run: BuildRun<'_>, backend: &dyn ModelBackend) -> Result<BuildOutcome, String> {
    let (work, tmp, sock) = (
        run.root.join("work"),
        run.root.join("tmp"),
        run.root.join("sock"),
    );
    for dir in [&work, &tmp, &sock] {
        std::fs::create_dir_all(dir).map_err(|e| format!("directory {}: {e}", dir.display()))?;
    }
    copy_workspace(run.repo, &work).map_err(|e| format!("copy tree: {e}"))?;
    let extension = work.join(HARNESS_EXTENSION);
    std::fs::copy(run.extension, &extension).map_err(|e| format!("extension not copied: {e}"))?;
    let snapshot = snapshot_workspace(&work).map_err(|e| format!("workspace snapshot: {e}"))?;

    let model = ModelProxy::bind(&sock).map_err(|e| format!("model channel: {e}"))?;
    let gate = GateChannel::bind(&sock).map_err(|e| format!("gate channel: {e}"))?;
    let policy = BuildPolicy {
        model: build_binding(),
    };
    let held = stellwerk_task::m5::session_identity::SessionDescription::new(
        "build",
        &tmp,
        stellwerk_task::m5::session_identity::ToolSet::listed(BUILD_HELD)
            .map_err(|e| format!("tool set: {e}"))?,
        BUILD_WINDOW,
        stellwerk_task::m5::session_identity::CodemodeState::AbsentAfterConfigLoad,
    )
    .map_err(|e| format!("session description: {e}"))?;

    let mut read_only = sandbox_roots();
    if let Some(bin) = run.pi.parent() {
        read_only.push(bin.to_path_buf());
        if let Some(agent) = bin.parent() {
            read_only.push(agent.join("install"));
        }
    }
    let sandbox = Sandbox {
        work: work.clone(),
        tmp: tmp.clone(),
        read_only,
        window: BUILD_WINDOW,
    };

    let mut args = build_args(&extension);
    for tail in [
        "--provider",
        "stellwerk",
        "--model",
        "proxy",
        "--mode",
        "json",
        "-p",
    ] {
        args.push(tail.to_string());
    }
    args.push(prompt(run.request));

    let home = run.root.join("home");
    std::fs::create_dir_all(&home).map_err(|e| format!("agent home: {e}"))?;
    let worker = SandboxWorker::new(
        FixtureEngine::new("/bin/true"),
        sandbox,
        run.pi,
        args,
        BUILD_BUDGET,
        vec![
            ("HOME".to_string(), home.display().to_string()),
            ("PATH".to_string(), "/usr/bin:/bin".to_string()),
            ("TMPDIR".to_string(), tmp.display().to_string()),
            (
                "STELLWERK_MODEL_SOCK".to_string(),
                model.socket().display().to_string(),
            ),
            (
                "STELLWERK_GATE_SOCK".to_string(),
                gate.socket().display().to_string(),
            ),
        ],
    )
    .with_sockets(model.socket(), gate.socket())
    .map_err(|e| format!("sockets: {}", e.0))?
    .with_registry(BUILD_REGISTRY);

    let attempt = CallAttempt {
        task_id: build_task_id(run.repo),
        call: Call {
            tool: "build".to_string(),
            module: BUILD_MODULE.to_string(),
            risk: ToolRisk::Classified(RiskClass::R0),
            data: DataClass::Public,
            model: build_binding(),
            interactive: false,
        },
        caller: PolicyLevel::L2Contributor,
        workspace_ref: "workspace".to_string(),
    };
    let store_path = build_receipt_store(run.root);
    let store = SqliteStore::open(&store_path)
        .map_err(|e| format!("Build receipt `{}`: {e}", store_path.display()))?;
    let recording = OutputRecording {
        inner: &worker,
        output: Mutex::new(String::new()),
    };
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| -> Result<BuildOutcome, String> {
        let model_thread = scope.spawn(|| serve_model_until_stopped(&model, backend, &stop));
        let gate_thread =
            scope.spawn(|| serve_gate_until_stopped_logged(&gate, &held, &policy, &stop, &work));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("runtime: {e}"))?;
        // `run_once` stops both servants only after return, therefore stop and
        // awakening is performed BEFORE result parsing: authorization refusal should not
        // leave flows in `accept`.
        let result = runtime.block_on(crate::execute(&attempt, &recording, &store));
        stop.store(true, Ordering::SeqCst);
        for socket in [model.socket(), gate.socket()] {
            wake(socket).map_err(|e| format!("wake {}: {e}", socket.display()))?;
        }
        let model_turns = model_thread
            .join()
            .map_err(|_| "model thread panicked".to_string())?
            .map_err(|e| format!("model channel: {e}"))?;
        let (gate_requests, gate) = gate_thread
            .join()
            .map_err(|_| "gate thread panicked".to_string())?
            .map_err(|e| format!("gate channel: {e}"))?;
        let decision = result.map_err(|e| format!("pi launch: {e}"))?;
        let output = recording
            .output
            .lock()
            .map_err(|_| "run output poisoned".to_string())?
            .clone();
        let candidate = changed_files(&work, &snapshot).map_err(|e| format!("candidate: {e}"))?;
        match accept_candidate(&work, &snapshot, &candidate)
            .map_err(|e| format!("workspace check: {e}"))?
        {
            CandidateVerdict::Clean => {}
            CandidateVerdict::Dirty(dirty) => {
                return Err(format!("dirty workspace tree: {}", dirty.files.join(", ")));
            }
        }
        Ok(BuildOutcome {
            model_turns,
            gate_requests,
            gate,
            output,
            decision,
            candidate,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{catch_unwind, AssertUnwindSafe};

    #[test]
    fn record_output_returns_worker_error_when_mutex_is_poisoned() {
        // Given: output mutex, poisoned by current thread panic
        let output = Mutex::new(String::new());
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Ok(_guard) = output.lock() {
                panic!("poison");
            }
        }));
        assert!(output.is_poisoned(), "mutex must be poisoned by the panic");

        // When: save output to poisoned mutex
        let result = record_output(&output, "agent answer");

        // Then: typed WorkerError, not panic
        assert_eq!(result, Err(WorkerError("output mutex poisoned".to_owned())));
    }
}
