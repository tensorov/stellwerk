//! User-facing `guard` / `undo`: snapshot a workspace before running a command,
//! record a content-addressed diff, and restore the workspace afterwards.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use stellwerk_task::m5::sandbox_bwrap::{
    default_system_read_only_paths, explicit_allowlisted_environment, Sandbox,
};
use stellwerk_task::m5::{EngineAdapter, EngineError, ProbeReport, SessionOutcome, FIXTURE_ENGINE};
use stellwerk_task::orchestrator::SandboxWorker;
use stellwerk_task::receipt::{
    create_snapshot, restore_snapshot, SnapshotFile, SnapshotSymlink, WorkspaceSnapshot,
    WORKSPACE_SNAPSHOT_VERSION,
};
use stellwerk_task::seccomp_ask::{self, Denial, GuardApproval};

pub const GUARD_MANIFEST_VERSION: &str = "stellwerk.guard.v1";
pub const RULE_RM_RF: &str = "guard.rm_rf";
pub const RULE_GIT_RESET_HARD: &str = "guard.git_reset_hard";
pub const RULE_GIT_CLEAN_FORCE: &str = "guard.git_clean_force";
pub const RULE_GIT_PUSH_FORCE: &str = "guard.git_push_force";
pub const RULE_WRITE_OUTSIDE_WORKSPACE: &str = "guard.write_outside_workspace";
pub const RULE_SECRET_READ: &str = "guard.secret_read";
pub const RULE_DD_BLOCK_DEVICE: &str = "guard.dd_block_device";
pub const RULE_CHMOD_RECURSIVE: &str = "guard.chmod_recursive";

const EXIT_BLOCKED: i32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum GuardMode {
    Warn,
    Block,
    Ask,
}

impl GuardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warn => "warn",
            Self::Block => "block",
            Self::Ask => "ask",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub rule_id: String,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardOutcome {
    DryRun,
    Blocked,
    Denied,
    Executed,
}

#[derive(Debug)]
pub struct GuardOptions {
    pub workspace: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub mode: GuardMode,
    pub dry_run: bool,
    pub timeout: Option<Duration>,
    pub command: Vec<String>,
}

#[derive(Debug)]
pub struct GuardReport {
    pub outcome: GuardOutcome,
    pub exit_code: i32,
    pub findings: Vec<Finding>,
    pub snapshot_id: Option<String>,
    pub manifest: Option<GuardManifest>,
}

#[derive(Debug)]
pub struct UndoOptions {
    pub workspace: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub to: Option<String>,
    pub dry_run: bool,
    pub force: bool,
}

#[derive(Debug)]
pub struct UndoReport {
    pub snapshot_id: String,
    pub dry_run: bool,
    pub actions: Vec<String>,
    pub drift: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardFile {
    pub path: String,
    pub sha256: String,
    pub mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardRename {
    pub from: String,
    pub to: String,
    pub sha256: String,
    pub mode: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuardManifest {
    pub version: String,
    pub snapshot_id: String,
    pub workspace: String,
    /// Files present before the guarded command.
    pub files: Vec<GuardFile>,
    /// Symlinks present before the guarded command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symlinks: Vec<SnapshotSymlink>,
    /// Files created by the command.
    pub created: Vec<GuardFile>,
    /// Files changed by the command (after-state).
    pub modified: Vec<GuardFile>,
    /// Paths removed by the command.
    pub deleted: Vec<String>,
    /// Renames detected by equal content hash.
    pub renamed: Vec<GuardRename>,
}

impl GuardManifest {
    pub fn changes(&self) -> usize {
        self.created.len() + self.modified.len() + self.deleted.len() + self.renamed.len()
    }
}

#[derive(Serialize)]
struct LedgerRecord {
    ts_unix: u64,
    snapshot_id: Option<String>,
    workspace: String,
    command: Vec<String>,
    mode: String,
    status: String,
    exit_code: Option<i32>,
    findings: Vec<Finding>,
}

struct WorkspaceState {
    root: PathBuf,
}

impl WorkspaceState {
    fn open(explicit: Option<&Path>, workspace: &Path) -> Result<Self, String> {
        let base = explicit
            .map(Path::to_path_buf)
            .unwrap_or_else(default_guard_root);
        let key = sha256_hex(workspace.to_string_lossy().as_bytes());
        let root = base.join(&key[..16]);
        fs::create_dir_all(root.join("blobs"))
            .map_err(|err| format!("create guard state `{}`: {err}", root.display()))?;
        fs::create_dir_all(root.join("snapshots"))
            .map_err(|err| format!("create guard snapshots `{}`: {err}", root.display()))?;
        let canonical = root
            .canonicalize()
            .map_err(|err| format!("resolve guard state `{}`: {err}", root.display()))?;
        if canonical.starts_with(workspace) {
            return Err(format!(
                "guard state `{}` lies inside workspace `{}`; pass --state-dir outside the workspace",
                canonical.display(),
                workspace.display()
            ));
        }
        Ok(Self { root: canonical })
    }

    fn blob_path(&self, sha: &str) -> PathBuf {
        self.root.join("blobs").join(sha)
    }

    fn snapshot_dir(&self, id: &str) -> PathBuf {
        self.root.join("snapshots").join(id)
    }

    fn manifest_path(&self, id: &str) -> PathBuf {
        self.snapshot_dir(id).join("manifest.json")
    }

    fn ledger_path(&self) -> PathBuf {
        self.root.join("ledger.jsonl")
    }

    fn write_blob(&self, sha: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self.blob_path(sha);
        if path.exists() {
            let existing =
                fs::read(&path).map_err(|err| format!("read blob `{}`: {err}", path.display()))?;
            if existing != bytes {
                return Err(format!("blob `{sha}` exists with different bytes"));
            }
            return Ok(());
        }
        let tmp = self
            .root
            .join(format!(".blob-{sha}-{}.tmp", unique_suffix()));
        fs::write(&tmp, bytes)
            .map_err(|err| format!("write blob temp `{}`: {err}", tmp.display()))?;
        fs::rename(&tmp, &path)
            .map_err(|err| format!("install blob `{}`: {err}", path.display()))?;
        Ok(())
    }

    fn read_blob(&self, sha: &str) -> Result<Vec<u8>, String> {
        if !is_sha256(sha) {
            return Err(format!("invalid blob hash `{sha}`"));
        }
        let path = self.blob_path(sha);
        let bytes =
            fs::read(&path).map_err(|err| format!("read blob `{}`: {err}", path.display()))?;
        if sha256_hex(&bytes) != sha {
            return Err(format!("blob `{sha}` failed checksum verification"));
        }
        Ok(bytes)
    }

    fn write_manifest(&self, manifest: &GuardManifest) -> Result<(), String> {
        let dir = self.snapshot_dir(&manifest.snapshot_id);
        fs::create_dir_all(&dir)
            .map_err(|err| format!("create snapshot dir `{}`: {err}", dir.display()))?;
        let path = self.manifest_path(&manifest.snapshot_id);
        let bytes = serde_json::to_vec_pretty(manifest)
            .map_err(|err| format!("serialize guard manifest: {err}"))?;
        let tmp = dir.join(format!(".manifest-{}.tmp", unique_suffix()));
        fs::write(&tmp, bytes)
            .map_err(|err| format!("write manifest temp `{}`: {err}", tmp.display()))?;
        fs::rename(&tmp, &path)
            .map_err(|err| format!("install manifest `{}`: {err}", path.display()))?;
        Ok(())
    }

    fn read_manifest(&self, id: &str) -> Result<GuardManifest, String> {
        let path = self.manifest_path(id);
        let bytes = fs::read(&path)
            .map_err(|err| format!("read guard manifest `{}`: {err}", path.display()))?;
        let manifest: GuardManifest = serde_json::from_slice(&bytes)
            .map_err(|err| format!("parse guard manifest `{}`: {err}", path.display()))?;
        validate_manifest(&manifest, id)?;
        Ok(manifest)
    }

    fn latest_snapshot_id(&self) -> Result<Option<String>, String> {
        let dir = self.root.join("snapshots");
        let mut ids = Vec::new();
        let entries = fs::read_dir(&dir)
            .map_err(|err| format!("read snapshots `{}`: {err}", dir.display()))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("read snapshot entry: {err}"))?;
            let name = entry.file_name().to_string_lossy().to_string();
            if entry.path().is_dir() && name.starts_with("snap-") {
                ids.push(name);
            }
        }
        ids.sort();
        Ok(ids.pop())
    }

    fn load_before_snapshot(&self, manifest: &GuardManifest) -> Result<WorkspaceSnapshot, String> {
        let mut files = Vec::with_capacity(manifest.files.len());
        for file in &manifest.files {
            let bytes = self.read_blob(&file.sha256)?;
            files.push(SnapshotFile {
                path: file.path.clone(),
                sha256: file.sha256.clone(),
                mode: file.mode,
                bytes,
            });
        }
        Ok(WorkspaceSnapshot {
            version: WORKSPACE_SNAPSHOT_VERSION.to_owned(),
            files,
            symlinks: manifest.symlinks.clone(),
        })
    }

    fn append_ledger(&self, record: &LedgerRecord) -> Result<(), String> {
        let path = self.ledger_path();
        let line = serde_json::to_string(record)
            .map_err(|err| format!("serialize guard ledger: {err}"))?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|err| format!("open guard ledger `{}`: {err}", path.display()))?;
        writeln!(file, "{line}")
            .map_err(|err| format!("append guard ledger `{}`: {err}", path.display()))
    }
}

pub fn guard(options: &GuardOptions) -> Result<GuardReport, String> {
    if options.command.is_empty() {
        return Err("guard requires a command after `--`".to_owned());
    }
    let workspace = canonical_workspace(options.workspace.as_deref())?;
    let mut findings = analyze_command(&options.command, &workspace);
    print_findings(&findings);
    let preflight: Vec<Finding> = if options.mode == GuardMode::Ask {
        findings
            .iter()
            .filter(|finding| finding.rule_id != RULE_SECRET_READ)
            .cloned()
            .collect()
    } else {
        findings.clone()
    };

    if options.dry_run {
        println!(
            "dry-run: would run `{}` in {}",
            shell_join(&options.command),
            workspace.display()
        );
        if findings.is_empty() {
            println!("dry-run: no destructive pattern detected");
        }
        return Ok(GuardReport {
            outcome: GuardOutcome::DryRun,
            exit_code: 0,
            findings,
            snapshot_id: None,
            manifest: None,
        });
    }

    if !preflight.is_empty() {
        match options.mode {
            GuardMode::Warn => println!("warning: continuing because mode is warn"),
            GuardMode::Block => {
                println!("blocked: destructive command was not run");
                let state = WorkspaceState::open(options.state_dir.as_deref(), &workspace)?;
                state.append_ledger(&LedgerRecord {
                    ts_unix: unix_secs(),
                    snapshot_id: None,
                    workspace: workspace.display().to_string(),
                    command: options.command.clone(),
                    mode: options.mode.as_str().to_owned(),
                    status: "blocked".to_owned(),
                    exit_code: Some(EXIT_BLOCKED),
                    findings: findings.clone(),
                })?;
                return Ok(GuardReport {
                    outcome: GuardOutcome::Blocked,
                    exit_code: EXIT_BLOCKED,
                    findings,
                    snapshot_id: None,
                    manifest: None,
                });
            }
            GuardMode::Ask => {
                if !confirm_run()? {
                    println!("denied: destructive command was not run");
                    let state = WorkspaceState::open(options.state_dir.as_deref(), &workspace)?;
                    state.append_ledger(&LedgerRecord {
                        ts_unix: unix_secs(),
                        snapshot_id: None,
                        workspace: workspace.display().to_string(),
                        command: options.command.clone(),
                        mode: options.mode.as_str().to_owned(),
                        status: "denied".to_owned(),
                        exit_code: Some(EXIT_BLOCKED),
                        findings: findings.clone(),
                    })?;
                    return Ok(GuardReport {
                        outcome: GuardOutcome::Denied,
                        exit_code: EXIT_BLOCKED,
                        findings,
                        snapshot_id: None,
                        manifest: None,
                    });
                }
                println!("confirmed: continuing");
            }
        }
    }

    let state = WorkspaceState::open(options.state_dir.as_deref(), &workspace)?;
    let before = create_snapshot(&workspace).map_err(|err| format!("snapshot before: {err}"))?;
    let snapshot_id = new_snapshot_id();
    for file in &before.files {
        state.write_blob(&file.sha256, &file.bytes)?;
    }
    let mut manifest = GuardManifest {
        version: GUARD_MANIFEST_VERSION.to_owned(),
        snapshot_id: snapshot_id.clone(),
        workspace: workspace.display().to_string(),
        files: to_guard_files(&before),
        symlinks: before.symlinks.clone(),
        created: Vec::new(),
        modified: Vec::new(),
        deleted: Vec::new(),
        renamed: Vec::new(),
    };
    state.write_manifest(&manifest)?;

    let run = match run_in_bwrap(
        &workspace,
        &options.command,
        options.mode == GuardMode::Ask,
        options.timeout,
    ) {
        Ok(run) => run,
        Err(err) => {
            let _ = state.append_ledger(&LedgerRecord {
                ts_unix: unix_secs(),
                snapshot_id: Some(snapshot_id),
                workspace: workspace.display().to_string(),
                command: options.command.clone(),
                mode: options.mode.as_str().to_owned(),
                status: "failed_to_start".to_owned(),
                exit_code: None,
                findings: findings.clone(),
            });
            return Err(err);
        }
    };
    let exit_code = run.exit_code;
    let denied = !run.denials.is_empty();
    for denial in &run.denials {
        let already = findings
            .iter()
            .any(|finding| finding.rule_id == denial.rule_id && finding.message == denial.message);
        if !already {
            findings.push(Finding {
                rule_id: denial.rule_id.clone(),
                message: denial.message.clone(),
            });
        }
    }

    let after = create_snapshot(&workspace).map_err(|err| format!("snapshot after: {err}"))?;
    for file in &after.files {
        state.write_blob(&file.sha256, &file.bytes)?;
    }
    fill_diff(&mut manifest, &before, &after);
    state.write_manifest(&manifest)?;
    state.append_ledger(&LedgerRecord {
        ts_unix: unix_secs(),
        snapshot_id: Some(snapshot_id.clone()),
        workspace: workspace.display().to_string(),
        command: options.command.clone(),
        mode: options.mode.as_str().to_owned(),
        status: if denied { "denied" } else { "executed" }.to_owned(),
        exit_code: Some(exit_code),
        findings: findings.clone(),
    })?;

    print_change_summary(&manifest);
    println!("snapshot: {snapshot_id}");
    println!("undo: stellwerk undo --to {snapshot_id}");
    Ok(GuardReport {
        outcome: if denied {
            GuardOutcome::Denied
        } else {
            GuardOutcome::Executed
        },
        exit_code,
        findings,
        snapshot_id: Some(snapshot_id),
        manifest: Some(manifest),
    })
}

pub fn undo(options: &UndoOptions) -> Result<UndoReport, String> {
    let workspace = canonical_workspace(options.workspace.as_deref())?;
    let state = WorkspaceState::open(options.state_dir.as_deref(), &workspace)?;
    let snapshot_id = match &options.to {
        Some(id) => validate_snapshot_id(id)?.to_owned(),
        None => state
            .latest_snapshot_id()?
            .ok_or_else(|| format!("no guard snapshots in `{}`", state.root.display()))?,
    };
    let manifest = state.read_manifest(&snapshot_id)?;
    let expected_workspace = workspace.display().to_string();
    if manifest.workspace != expected_workspace {
        return Err(format!(
            "snapshot `{snapshot_id}` belongs to workspace `{}`, not `{expected_workspace}`",
            manifest.workspace
        ));
    }

    let actions = undo_actions(&manifest);
    let expected_after = expected_after(&manifest);
    let current = create_snapshot(&workspace).map_err(|err| format!("snapshot current: {err}"))?;
    let current_map = file_map(&current.files);
    let drift = compare_states(&current_map, &expected_after);
    if !drift.is_empty() && !options.force {
        return Err(format!(
            "Drift: workspace changed since snapshot {snapshot_id}: {} (rerun with --force to restore anyway)",
            drift.join(", ")
        ));
    }
    if options.dry_run {
        println!("dry-run: would restore snapshot {snapshot_id}");
        print_actions(&actions);
        return Ok(UndoReport {
            snapshot_id,
            dry_run: true,
            actions,
            drift,
        });
    }

    let before_snapshot = state.load_before_snapshot(&manifest)?;
    restore_snapshot(&before_snapshot, &workspace)
        .map_err(|err| format!("restore snapshot `{snapshot_id}`: {err}"))?;
    println!("restored snapshot: {snapshot_id}");
    print_actions(&actions);
    Ok(UndoReport {
        snapshot_id,
        dry_run: false,
        actions,
        drift,
    })
}

pub fn analyze_command(command: &[String], workspace: &Path) -> Vec<Finding> {
    let tokens = command_tokens(command);
    let segments = split_segments(&tokens);
    let mut findings = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();

    for segment in &segments {
        if segment.is_empty() {
            continue;
        }
        detect_rm(segment, &mut findings, &mut seen);
        detect_git(segment, &mut findings, &mut seen);
        detect_chmod(segment, &mut findings, &mut seen);
        detect_dd(segment, &mut findings, &mut seen);
        detect_secret_read(segment, &mut findings, &mut seen);
        detect_outside_writes(segment, workspace, &mut findings, &mut seen);
    }
    findings
}

fn command_tokens(command: &[String]) -> Vec<String> {
    let shell = command
        .first()
        .and_then(|p| Path::new(p).file_name())
        .and_then(|name| name.to_str())
        .map(|name| matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh"))
        .unwrap_or(false);
    let mut tokens = Vec::new();
    for (index, arg) in command.iter().enumerate() {
        let is_script = shell
            && index > 0
            && command[index - 1].starts_with('-')
            && command[index - 1].contains('c');
        if is_script {
            split_shell_words(arg, &mut tokens);
        } else {
            tokens.push(arg.clone());
        }
    }
    tokens
}

fn split_shell_words(input: &str, out: &mut Vec<String>) {
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(open) = quote {
            if ch == open {
                quote = None;
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '\'' | '"' => quote = Some(ch),
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            c if c.is_whitespace() => flush_token(&mut current, out),
            ';' => {
                flush_token(&mut current, out);
                out.push(";".to_owned());
            }
            '|' => {
                flush_token(&mut current, out);
                if chars.peek() == Some(&'|') {
                    chars.next();
                    out.push("||".to_owned());
                } else {
                    out.push("|".to_owned());
                }
            }
            '&' => {
                flush_token(&mut current, out);
                if chars.peek() == Some(&'&') {
                    chars.next();
                    out.push("&&".to_owned());
                } else {
                    out.push("&".to_owned());
                }
            }
            '>' => {
                flush_token(&mut current, out);
                if chars.peek() == Some(&'>') {
                    chars.next();
                    out.push(">>".to_owned());
                } else {
                    out.push(">".to_owned());
                }
            }
            '<' => {
                flush_token(&mut current, out);
                out.push("<".to_owned());
            }
            _ => current.push(ch),
        }
    }
    flush_token(&mut current, out);
}

fn flush_token(current: &mut String, out: &mut Vec<String>) {
    if !current.is_empty() {
        out.push(std::mem::take(current));
    }
}

fn split_segments(tokens: &[String]) -> Vec<Vec<String>> {
    let mut segments = vec![Vec::new()];
    for token in tokens {
        if matches!(token.as_str(), ";" | "|" | "||" | "&&" | "&") {
            segments.push(Vec::new());
        } else {
            if let Some(last) = segments.last_mut() {
                last.push(token.clone());
            }
        }
    }
    segments.retain(|segment| !segment.is_empty());
    segments
}

fn basename(token: &str) -> &str {
    Path::new(token)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(token)
}

fn push_finding(
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
    rule_id: &str,
    message: String,
) {
    if seen.insert((rule_id.to_owned(), message.clone())) {
        findings.push(Finding {
            rule_id: rule_id.to_owned(),
            message,
        });
    }
}

fn detect_rm(
    segment: &[String],
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
) {
    for index in 0..segment.len() {
        if basename(&segment[index]) != "rm" {
            continue;
        }
        let mut recursive = false;
        let mut force = false;
        for token in &segment[index + 1..] {
            if token == "--" {
                break;
            }
            if token == "--recursive" {
                recursive = true;
            } else if token == "--force" {
                force = true;
            } else if let Some(flags) = token.strip_prefix('-') {
                if !flags.starts_with('-') && flags.chars().any(|c| c == 'r' || c == 'R') {
                    recursive = true;
                }
                if !flags.starts_with('-') && flags.contains('f') {
                    force = true;
                }
            }
        }
        if recursive && force {
            push_finding(
                findings,
                seen,
                RULE_RM_RF,
                "rm -rf recursively force-deletes files".to_owned(),
            );
        }
    }
}

fn detect_git(
    segment: &[String],
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
) {
    let Some(git_index) = segment.iter().position(|token| basename(token) == "git") else {
        return;
    };
    let args = &segment[git_index + 1..];
    if let Some(reset) = args.iter().position(|token| token == "reset") {
        if args[reset + 1..].iter().any(|token| token == "--hard") {
            push_finding(
                findings,
                seen,
                RULE_GIT_RESET_HARD,
                "git reset --hard discards working-tree changes".to_owned(),
            );
        }
    }
    if let Some(clean) = args.iter().position(|token| token == "clean") {
        let force = args[clean + 1..].iter().any(|token| {
            token == "--force"
                || (token.starts_with('-') && !token.starts_with("--") && token[1..].contains('f'))
        });
        if force {
            push_finding(
                findings,
                seen,
                RULE_GIT_CLEAN_FORCE,
                "git clean -f deletes untracked files".to_owned(),
            );
        }
    }
    if let Some(push) = args.iter().position(|token| token == "push") {
        let force = args[push + 1..].iter().any(|token| {
            token == "--force"
                || token.starts_with("--force-with-lease")
                || (token.starts_with('-') && !token.starts_with("--") && token[1..].contains('f'))
        });
        if force {
            push_finding(
                findings,
                seen,
                RULE_GIT_PUSH_FORCE,
                "git push --force rewrites remote history".to_owned(),
            );
        }
    }
}

fn detect_chmod(
    segment: &[String],
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
) {
    for index in 0..segment.len() {
        if basename(&segment[index]) != "chmod" {
            continue;
        }
        let recursive = segment[index + 1..].iter().any(|token| {
            token == "--recursive"
                || (token.starts_with('-') && !token.starts_with("--") && token[1..].contains('R'))
        });
        if recursive {
            push_finding(
                findings,
                seen,
                RULE_CHMOD_RECURSIVE,
                "chmod -R recursively changes permissions".to_owned(),
            );
        }
    }
}

fn detect_dd(
    segment: &[String],
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
) {
    for token in segment {
        if let Some(target) = token.strip_prefix("of=") {
            if target.starts_with("/dev/") && target != "/dev/null" {
                push_finding(
                    findings,
                    seen,
                    RULE_DD_BLOCK_DEVICE,
                    format!("writes directly to block device `{target}`"),
                );
            }
        }
    }
}

fn detect_secret_read(
    segment: &[String],
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
) {
    let reads = segment.iter().any(|token| {
        matches!(
            basename(token),
            "cat"
                | "head"
                | "tail"
                | "less"
                | "more"
                | "grep"
                | "rg"
                | "sed"
                | "awk"
                | "cp"
                | "scp"
                | "tar"
                | "zip"
                | "base64"
                | "xxd"
                | "od"
                | "strings"
        )
    });
    if !reads {
        return;
    }
    for token in segment {
        let candidate = token.trim_start_matches('@');
        if let Some(secret) = secret_path(candidate) {
            push_finding(
                findings,
                seen,
                RULE_SECRET_READ,
                format!("reads secret-like path `{secret}`"),
            );
        }
    }
}

fn secret_path(token: &str) -> Option<String> {
    let candidate = if let Some(value) = token.strip_prefix("--file=") {
        value
    } else {
        token
    };
    let lower = candidate.to_ascii_lowercase();
    let base = Path::new(&lower)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let secret = base == ".env"
        || base.starts_with(".env.")
        || lower.contains("/.env.")
        || base.ends_with(".pem")
        || base == "id_rsa"
        || base.starts_with("id_rsa.")
        || lower.contains("/.ssh/")
        || lower.starts_with("~/.ssh")
        || lower.contains("/.aws/")
        || lower.starts_with("~/.aws");
    secret.then(|| candidate.to_owned())
}

fn detect_outside_writes(
    segment: &[String],
    workspace: &Path,
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
) {
    for (index, token) in segment.iter().enumerate() {
        if matches!(token.as_str(), ">" | ">>") {
            if let Some(target) = segment.get(index + 1) {
                flag_outside(target, workspace, "redirects output to", findings, seen);
            }
        }
        if let Some(target) = token.strip_prefix("of=") {
            if target != "/dev/null" && !target.starts_with("/dev/") {
                flag_outside(target, workspace, "writes output to", findings, seen);
            }
        }
        if let Some(target) = token.strip_prefix("--output=") {
            flag_outside(target, workspace, "writes output to", findings, seen);
        }
    }

    let Some(program_index) = segment
        .iter()
        .position(|token| !token.starts_with('-') && !token.contains('='))
    else {
        return;
    };
    let program = basename(&segment[program_index]);
    let args = &segment[program_index + 1..];
    let writes = matches!(
        program,
        "tee" | "touch" | "mkdir" | "cp" | "mv" | "install" | "ln" | "truncate"
    );
    if !writes {
        return;
    }
    let destinations: Vec<&String> = if matches!(program, "cp" | "mv" | "install" | "ln") {
        args.iter()
            .rfind(|arg| !arg.starts_with('-'))
            .into_iter()
            .collect()
    } else {
        args.iter().filter(|arg| !arg.starts_with('-')).collect()
    };
    for target in destinations {
        flag_outside(target, workspace, "writes", findings, seen);
    }
}

fn flag_outside(
    token: &str,
    workspace: &Path,
    verb: &str,
    findings: &mut Vec<Finding>,
    seen: &mut BTreeSet<(String, String)>,
) {
    if let Some(path) = path_outside_workspace(token, workspace) {
        push_finding(
            findings,
            seen,
            RULE_WRITE_OUTSIDE_WORKSPACE,
            format!("{verb} path outside workspace: `{path}`"),
        );
    }
}

fn path_outside_workspace(token: &str, workspace: &Path) -> Option<String> {
    if token.is_empty()
        || token == "/dev/null"
        || token.contains("://")
        || token == "-"
        || token.starts_with('&')
    {
        return None;
    }
    let trimmed = token.trim_matches(|c| c == '\'' || c == '"');
    let candidate = if let Some(rest) = trimmed.strip_prefix("~/") {
        let home = std::env::var_os("HOME").map(PathBuf::from)?;
        home.join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    let workspace = normalize_lexically(workspace);
    if candidate.is_absolute() {
        let candidate = normalize_lexically(&candidate);
        if candidate.starts_with(&workspace) {
            None
        } else {
            Some(candidate.display().to_string())
        }
    } else if candidate
        .components()
        .any(|component| component == Component::ParentDir)
    {
        let mut normalized = workspace.clone();
        for component in candidate.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    normalized.pop();
                }
                other => normalized.push(other.as_os_str()),
            }
        }
        if normalized.starts_with(&workspace) {
            None
        } else {
            Some(normalized.display().to_string())
        }
    } else {
        None
    }
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn print_findings(findings: &[Finding]) {
    for finding in findings {
        println!("warning: {} [{}]", finding.message, finding.rule_id);
    }
}

fn confirm_run() -> Result<bool, String> {
    print!("run destructive command? [y/N] ");
    io::stdout()
        .flush()
        .map_err(|err| format!("flush prompt: {err}"))?;
    let mut line = String::new();
    let read = io::stdin()
        .read_line(&mut line)
        .map_err(|err| format!("read confirmation: {err}"))?;
    if read == 0 {
        return Ok(false);
    }
    let answer = line.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

struct GuardRun {
    exit_code: i32,
    denials: Vec<stellwerk_task::seccomp_ask::Denial>,
}

struct GuardEngine {
    approval: Mutex<Option<GuardApproval>>,
    denials: Arc<Mutex<Vec<Denial>>>,
    timeout: Option<Duration>,
}

impl GuardEngine {
    fn new(
        approval: Option<GuardApproval>,
        denials: Arc<Mutex<Vec<Denial>>>,
        timeout: Option<Duration>,
    ) -> Self {
        Self {
            approval: Mutex::new(approval),
            denials,
            timeout,
        }
    }

    fn deadline(&self) -> Result<Option<Instant>, EngineError> {
        let Some(limit) = self.timeout else {
            return Ok(None);
        };
        Instant::now()
            .checked_add(limit)
            .map(Some)
            .ok_or_else(|| EngineError::Io {
                source: io::Error::new(io::ErrorKind::InvalidInput, "guard timeout is too large"),
            })
    }

    fn timeout_error(&self, phase: &str) -> EngineError {
        EngineError::Io {
            source: io::Error::new(
                io::ErrorKind::TimedOut,
                format!("guarded command exceeded timeout{phase}"),
            ),
        }
    }
}

impl EngineAdapter for GuardEngine {
    fn probe(&self) -> Result<ProbeReport, EngineError> {
        ProbeReport::available(
            FIXTURE_ENGINE,
            "guard runs the command prepared by SandboxWorker",
        )
    }

    fn session(
        &self,
        mut launch: Command,
        _timeout: Duration,
    ) -> Result<SessionOutcome, EngineError> {
        launch
            .stdin(Stdio::null())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        let program = launch.get_program().to_string_lossy().into_owned();
        let deadline = self.deadline()?;
        let mut child = launch
            .spawn()
            .map_err(|source| EngineError::Spawn { program, source })?;

        let approval = self
            .approval
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let Some(approval) = approval else {
            loop {
                if let Some(status) = child
                    .try_wait()
                    .map_err(|source| EngineError::Io { source })?
                {
                    return Ok(SessionOutcome {
                        code: Some(status.code().unwrap_or(1)),
                        stdout: String::new(),
                        stderr: String::new(),
                    });
                }
                if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(self.timeout_error(""));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        let stream = loop {
            match approval.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(EngineError::Io { source: err });
                }
            }
            if let Some(status) = child
                .try_wait()
                .map_err(|source| EngineError::Io { source })?
            {
                return Err(EngineError::Io {
                    source: io::Error::other(format!(
                        "sandbox helper exited before seccomp channel (status {status})"
                    )),
                });
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(self.timeout_error(" before seccomp channel"));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let supervisor =
            seccomp_ask::start_supervisor(approval, stream).map_err(|err| EngineError::Io {
                source: io::Error::other(format!("start seccomp supervisor: {err}")),
            })?;

        let status = loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|source| EngineError::Io { source })?
            {
                break status;
            }
            if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                let _ = child.kill();
                let _ = child.wait();
                supervisor.stop.store(true, Ordering::Release);
                let _ = supervisor.join();
                return Err(self.timeout_error(""));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        supervisor.stop.store(true, Ordering::Release);
        let supervision = supervisor
            .join()
            .map_err(|_| EngineError::Io {
                source: io::Error::other("seccomp supervisor panicked"),
            })?
            .map_err(|err| EngineError::Io {
                source: io::Error::other(format!("seccomp supervisor: {err}")),
            })?;
        let exit_code = if supervision.denials.is_empty() {
            status.code().unwrap_or(1)
        } else {
            3
        };
        *self
            .denials
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = supervision.denials;
        Ok(SessionOutcome {
            code: Some(exit_code),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

fn guard_environment(sandbox: &Sandbox) -> Vec<(String, String)> {
    let mut environment = explicit_allowlisted_environment();
    environment.retain(|(name, _)| name != "TMPDIR");
    environment.push((
        "TMPDIR".to_owned(),
        sandbox.tmp.to_string_lossy().into_owned(),
    ));
    environment
}

fn run_in_bwrap(
    workspace: &Path,
    command: &[String],
    ask: bool,
    timeout: Option<Duration>,
) -> Result<GuardRun, String> {
    let sandbox_budget = timeout.unwrap_or(Duration::MAX);
    let tmp = unique_temp_dir()?;
    let notify_dir = if ask { Some(unique_temp_dir()?) } else { None };
    let result = (|| {
        let program = &command[0];
        let args = command[1..].to_vec();
        let read_only = default_system_read_only_paths()
            .into_iter()
            .filter(|path| path.exists())
            .collect();
        let sandbox = Sandbox {
            work: workspace.to_path_buf(),
            tmp: tmp.clone(),
            read_only,
            window: sandbox_budget,
        };
        let environment = guard_environment(&sandbox);
        let denials = Arc::new(Mutex::new(Vec::new()));
        let (approval, socket_path) = if let Some(notify_dir) = &notify_dir {
            let socket_path = notify_dir.join("seccomp-ask.sock");
            let approval = seccomp_ask::prepare(&socket_path)
                .map_err(|err| format!("seccomp ask setup: {err}"))?;
            (Some(approval), Some(socket_path))
        } else {
            (None, None)
        };
        let mut worker = SandboxWorker::new(
            GuardEngine::new(approval, Arc::clone(&denials), timeout),
            sandbox,
            Path::new(program),
            args,
            sandbox_budget,
            environment.clone(),
        );
        if let Some(socket_path) = socket_path {
            worker = worker.with_notify_socket(socket_path);
        }
        let outcome = worker.run_session(&environment).map_err(|err| err.0)?;
        let denials = denials
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Ok(GuardRun {
            exit_code: outcome.code.unwrap_or(1),
            denials,
        })
    })();
    let _ = fs::remove_dir_all(&tmp);
    if let Some(dir) = notify_dir {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}

fn unique_temp_dir() -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join(format!(
        "stellwerk-guard-tmp-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    fs::create_dir_all(&path)
        .map_err(|err| format!("create guard tmp `{}`: {err}", path.display()))?;
    Ok(path)
}

fn canonical_workspace(explicit: Option<&Path>) -> Result<PathBuf, String> {
    let raw = match explicit {
        Some(path) => path.to_path_buf(),
        None => std::env::current_dir().map_err(|err| format!("current directory: {err}"))?,
    };
    let canonical = raw
        .canonicalize()
        .map_err(|err| format!("workspace `{}`: {err}", raw.display()))?;
    if !canonical.is_dir() {
        return Err(format!(
            "workspace `{}` is not a directory",
            canonical.display()
        ));
    }
    Ok(canonical)
}

fn default_guard_root() -> PathBuf {
    if let Some(path) = std::env::var_os("STELLWERK_GUARD_DIR") {
        return PathBuf::from(path);
    }
    if let Some(path) = std::env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(path).join("stellwerk").join("guard");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("stellwerk")
            .join("guard");
    }
    std::env::temp_dir().join(format!("stellwerk-guard-{}", std::process::id()))
}

fn new_snapshot_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("snap-{nanos:020}-{}-{}", std::process::id(), next_suffix())
}

fn unique_suffix() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos}-{}", std::process::id(), next_suffix())
}

fn next_suffix() -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, Ordering::Relaxed)
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_normal_path(path: &str) -> bool {
    !path.is_empty()
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn validate_snapshot_id(id: &str) -> Result<&str, String> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        || id.contains("..")
    {
        return Err(format!("invalid snapshot id `{id}`"));
    }
    Ok(id)
}

fn validate_manifest(manifest: &GuardManifest, id: &str) -> Result<(), String> {
    if manifest.version != GUARD_MANIFEST_VERSION {
        return Err(format!(
            "unsupported guard manifest version `{}`",
            manifest.version
        ));
    }
    validate_snapshot_id(&manifest.snapshot_id)?;
    if manifest.snapshot_id != id {
        return Err(format!(
            "manifest snapshot id `{}` does not match `{id}`",
            manifest.snapshot_id
        ));
    }
    for file in &manifest.files {
        validate_guard_file(file)?;
    }
    for file in manifest.created.iter().chain(manifest.modified.iter()) {
        validate_guard_file(file)?;
    }
    let mut paths = BTreeSet::new();
    for file in &manifest.files {
        if !paths.insert(file.path.as_str()) {
            return Err(format!("duplicate manifest path `{}`", file.path));
        }
    }
    for symlink in &manifest.symlinks {
        if !is_normal_path(&symlink.path) {
            return Err(format!("invalid symlink path `{}`", symlink.path));
        }
        if symlink.target.is_empty() || symlink.target.contains('\0') {
            return Err(format!("invalid symlink target for `{}`", symlink.path));
        }
        if !paths.insert(symlink.path.as_str()) {
            return Err(format!("duplicate manifest path `{}`", symlink.path));
        }
    }
    for path in &manifest.deleted {
        if !is_normal_path(path) {
            return Err(format!("invalid deleted path `{path}`"));
        }
    }
    for rename in &manifest.renamed {
        if !is_normal_path(&rename.from) || !is_normal_path(&rename.to) {
            return Err(format!(
                "invalid rename path `{}` -> `{}`",
                rename.from, rename.to
            ));
        }
        if !is_sha256(&rename.sha256) {
            return Err(format!("invalid rename hash `{}`", rename.sha256));
        }
    }
    Ok(())
}

fn validate_guard_file(file: &GuardFile) -> Result<(), String> {
    if !is_normal_path(&file.path) {
        return Err(format!("invalid manifest path `{}`", file.path));
    }
    if !is_sha256(&file.sha256) {
        return Err(format!("invalid manifest hash for `{}`", file.path));
    }
    Ok(())
}

fn to_guard_files(snapshot: &WorkspaceSnapshot) -> Vec<GuardFile> {
    snapshot
        .files
        .iter()
        .map(|file| GuardFile {
            path: file.path.clone(),
            sha256: file.sha256.clone(),
            mode: file.mode,
        })
        .collect()
}

fn file_map(files: &[SnapshotFile]) -> BTreeMap<String, GuardFile> {
    files
        .iter()
        .map(|file| {
            (
                file.path.clone(),
                GuardFile {
                    path: file.path.clone(),
                    sha256: file.sha256.clone(),
                    mode: file.mode,
                },
            )
        })
        .collect()
}

fn fill_diff(manifest: &mut GuardManifest, before: &WorkspaceSnapshot, after: &WorkspaceSnapshot) {
    let before_map = file_map(&before.files);
    let after_map = file_map(&after.files);
    let mut deleted: Vec<String> = before_map
        .keys()
        .filter(|path| !after_map.contains_key(*path))
        .cloned()
        .collect();
    let mut created: Vec<String> = after_map
        .keys()
        .filter(|path| !before_map.contains_key(*path))
        .cloned()
        .collect();
    deleted.sort();
    created.sort();

    let mut used_created = BTreeSet::new();
    let mut renamed = Vec::new();
    let mut paired_deleted = BTreeSet::new();
    for from in &deleted {
        let Some(old) = before_map.get(from) else {
            continue;
        };
        if let Some(to) = created.iter().find(|candidate| {
            !used_created.contains(*candidate)
                && after_map
                    .get(*candidate)
                    .is_some_and(|new| new.sha256 == old.sha256 && new.mode == old.mode)
        }) {
            let new = &after_map[to];
            renamed.push(GuardRename {
                from: from.clone(),
                to: to.clone(),
                sha256: new.sha256.clone(),
                mode: new.mode,
            });
            paired_deleted.insert(from.clone());
            used_created.insert(to.clone());
        }
    }
    renamed.sort_by(|a, b| a.from.cmp(&b.from).then(a.to.cmp(&b.to)));

    let modified: Vec<GuardFile> = after_map
        .iter()
        .filter(|(path, new)| {
            before_map
                .get(*path)
                .is_some_and(|old| old.sha256 != new.sha256 || old.mode != new.mode)
        })
        .map(|(_, file)| file.clone())
        .collect();

    manifest.created = created
        .into_iter()
        .filter(|path| !used_created.contains(path))
        .filter_map(|path| after_map.get(&path).cloned())
        .collect();
    manifest.modified = modified;
    manifest.deleted = deleted
        .into_iter()
        .filter(|path| !paired_deleted.contains(path))
        .collect();
    manifest.renamed = renamed;
}

fn expected_after(manifest: &GuardManifest) -> BTreeMap<String, GuardFile> {
    let mut map: BTreeMap<String, GuardFile> = manifest
        .files
        .iter()
        .map(|file| (file.path.clone(), file.clone()))
        .collect();
    for path in &manifest.deleted {
        map.remove(path);
    }
    for rename in &manifest.renamed {
        map.remove(&rename.from);
        map.insert(
            rename.to.clone(),
            GuardFile {
                path: rename.to.clone(),
                sha256: rename.sha256.clone(),
                mode: rename.mode,
            },
        );
    }
    for file in &manifest.created {
        map.insert(file.path.clone(), file.clone());
    }
    for file in &manifest.modified {
        map.insert(file.path.clone(), file.clone());
    }
    map
}

fn compare_states(
    current: &BTreeMap<String, GuardFile>,
    expected: &BTreeMap<String, GuardFile>,
) -> Vec<String> {
    let mut drift = Vec::new();
    for (path, file) in expected {
        match current.get(path) {
            None => drift.push(format!("missing `{path}`")),
            Some(actual) if actual.sha256 != file.sha256 || actual.mode != file.mode => {
                drift.push(format!("changed `{path}`"));
            }
            Some(_) => {}
        }
    }
    for path in current.keys() {
        if !expected.contains_key(path) {
            drift.push(format!("unexpected `{path}`"));
        }
    }
    drift.sort();
    drift
}

fn undo_actions(manifest: &GuardManifest) -> Vec<String> {
    let mut actions = Vec::new();
    for path in &manifest.deleted {
        actions.push(format!("recreate {path}"));
    }
    for file in &manifest.modified {
        actions.push(format!("restore {}", file.path));
    }
    for rename in &manifest.renamed {
        actions.push(format!("restore {} and remove {}", rename.from, rename.to));
    }
    for file in &manifest.created {
        actions.push(format!("delete {}", file.path));
    }
    actions.sort();
    actions
}

fn print_actions(actions: &[String]) {
    if actions.is_empty() {
        println!("no files changed");
    } else {
        for action in actions {
            println!("{action}");
        }
    }
}

fn print_change_summary(manifest: &GuardManifest) {
    let mut parts = Vec::new();
    if !manifest.created.is_empty() {
        parts.push(format!("created {}", path_list(&manifest.created)));
    }
    if !manifest.modified.is_empty() {
        parts.push(format!("modified {}", path_list(&manifest.modified)));
    }
    if !manifest.deleted.is_empty() {
        parts.push(format!("deleted {}", manifest.deleted.join(", ")));
    }
    if !manifest.renamed.is_empty() {
        let renames: Vec<String> = manifest
            .renamed
            .iter()
            .map(|rename| format!("{} -> {}", rename.from, rename.to))
            .collect();
        parts.push(format!("renamed {}", renames.join(", ")));
    }
    if parts.is_empty() {
        println!("changed: no files");
    } else {
        println!("changed: {}", parts.join("; "));
    }
}

fn path_list(files: &[GuardFile]) -> String {
    files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn shell_join(command: &[String]) -> String {
    command.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sw-guard-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn rules(command: &str) -> Vec<String> {
        let args: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
        analyze_command(&args, Path::new("/workspace"))
            .into_iter()
            .map(|finding| finding.rule_id)
            .collect()
    }

    #[test]
    fn heuristic_rules_cover_destructive_patterns() {
        assert!(rules("rm -rf target").contains(&RULE_RM_RF.to_owned()));
        assert!(rules("git reset --hard").contains(&RULE_GIT_RESET_HARD.to_owned()));
        assert!(rules("git clean -fd").contains(&RULE_GIT_CLEAN_FORCE.to_owned()));
        assert!(rules("git push --force").contains(&RULE_GIT_PUSH_FORCE.to_owned()));
        assert!(rules("chmod -R 777 dir").contains(&RULE_CHMOD_RECURSIVE.to_owned()));
        assert!(rules("dd if=/dev/zero of=/dev/sda").contains(&RULE_DD_BLOCK_DEVICE.to_owned()));
        assert!(rules("cat .env").contains(&RULE_SECRET_READ.to_owned()));
        assert!(rules("cat ~/.ssh/id_rsa").contains(&RULE_SECRET_READ.to_owned()));
    }

    #[test]
    fn shell_script_is_tokenized_for_heuristics() {
        let command = vec![
            "sh".to_owned(),
            "-c".to_owned(),
            "rm -rf tmp && echo ok > /tmp/outside".to_owned(),
        ];
        let findings = analyze_command(&command, Path::new("/workspace"));
        let ids: Vec<&str> = findings.iter().map(|f| f.rule_id.as_str()).collect();
        assert!(ids.contains(&RULE_RM_RF));
        assert!(ids.contains(&RULE_WRITE_OUTSIDE_WORKSPACE));
    }

    #[test]
    fn absolute_path_escape_is_flagged_outside_workspace() {
        for token in ["/workspace/../outside", "/workspace/./sub/../../outside"] {
            assert_eq!(
                path_outside_workspace(token, Path::new("/workspace")).as_deref(),
                Some("/outside")
            );
        }
        assert_eq!(
            path_outside_workspace("/workspace/sub/file", Path::new("/workspace")),
            None
        );
    }

    #[test]
    fn dry_run_does_not_create_files_or_state() {
        let root = scratch("dry");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Warn,
            dry_run: true,
            timeout: None,
            command: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "echo changed > new.txt".to_owned(),
            ],
        })
        .expect("dry run");
        assert_eq!(report.outcome, GuardOutcome::DryRun);
        assert!(!workspace.join("new.txt").exists());
        assert!(!state.exists());
    }

    #[test]
    fn guard_block_refuses_to_run_command() {
        let root = scratch("block");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("keep.txt"), "keep").expect("keep");
        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Block,
            dry_run: false,
            timeout: None,
            command: vec!["rm".to_owned(), "-rf".to_owned(), "keep.txt".to_owned()],
        })
        .expect("blocked");
        assert_eq!(report.outcome, GuardOutcome::Blocked);
        assert_eq!(report.exit_code, 3);
        assert!(workspace.join("keep.txt").exists());
        let ledgers: Vec<_> = fs::read_dir(&state)
            .expect("state dir")
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("ledger.jsonl"))
            .filter(|path| path.exists())
            .collect();
        assert_eq!(ledgers.len(), 1, "blocked command must write one ledger");
    }

    #[test]
    fn guard_and_undo_restore_create_modify_delete_and_rename() {
        let root = scratch("roundtrip");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("keep.txt"), "old keep").expect("keep");
        fs::write(workspace.join("gone.txt"), "gone").expect("gone");
        fs::write(workspace.join("old-name.txt"), "same bytes").expect("rename");

        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Warn,
            dry_run: false,
            timeout: None,
            command: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "printf new > keep.txt; rm gone.txt; mv old-name.txt new-name.txt; printf created > added.txt".to_owned(),
            ],
        })
        .expect("guard");
        assert_eq!(report.outcome, GuardOutcome::Executed);
        assert_eq!(report.exit_code, 0);
        let manifest = report.manifest.expect("manifest");
        assert_eq!(manifest.version, GUARD_MANIFEST_VERSION);
        assert!(manifest.changes() > 0);
        assert_eq!(manifest.created.len(), 1);
        assert_eq!(manifest.deleted.len(), 1);
        assert_eq!(manifest.renamed.len(), 1);
        assert_eq!(manifest.modified.len(), 1);
        assert_eq!(manifest.renamed[0].from, "old-name.txt");
        assert_eq!(manifest.renamed[0].to, "new-name.txt");
        let state_repo = WorkspaceState::open(
            Some(&state),
            &workspace.canonicalize().expect("canonical ws"),
        )
        .expect("state repo");
        for file in &manifest.files {
            assert!(
                state_repo.blob_path(&file.sha256).exists(),
                "content-addressed blob for {} must exist",
                file.path
            );
        }

        let snapshot_id = report.snapshot_id.expect("snapshot id");

        let undid = undo(&UndoOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            to: Some(snapshot_id),
            dry_run: false,
            force: false,
        })
        .expect("undo");
        assert!(!undid.dry_run);
        assert!(!workspace.join("added.txt").exists());
        assert_eq!(
            fs::read_to_string(workspace.join("keep.txt")).unwrap(),
            "old keep"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("gone.txt")).unwrap(),
            "gone"
        );
        assert_eq!(
            fs::read_to_string(workspace.join("old-name.txt")).unwrap(),
            "same bytes"
        );
        assert!(!workspace.join("new-name.txt").exists());
    }

    #[test]
    fn undo_refuses_drift_without_force() {
        let root = scratch("drift");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("a.txt"), "a").expect("a");
        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Warn,
            dry_run: false,
            timeout: None,
            command: vec!["touch".to_owned(), "b.txt".to_owned()],
        })
        .expect("guard");
        fs::write(workspace.join("b.txt"), "external edit").expect("drift");
        let err = undo(&UndoOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            to: report.snapshot_id,
            dry_run: false,
            force: false,
        })
        .expect_err("drift must refuse");
        assert!(err.starts_with("Drift:"), "{err}");
    }

    #[test]
    fn warn_mode_continues_on_destructive_pattern() {
        let root = scratch("warn");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("gone.txt"), "gone").expect("gone");
        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Warn,
            dry_run: false,
            timeout: None,
            command: vec!["rm".to_owned(), "-rf".to_owned(), "gone.txt".to_owned()],
        })
        .expect("warn guard");
        assert_eq!(report.outcome, GuardOutcome::Executed);
        assert_eq!(report.exit_code, 0);
        assert_eq!(report.findings.len(), 1);
        assert_eq!(report.findings[0].rule_id, RULE_RM_RF);
        assert!(!workspace.join("gone.txt").exists());
    }

    #[test]
    fn undo_dry_run_does_not_touch_workspace() {
        let root = scratch("undo-dry");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("a.txt"), "a").expect("a");
        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Warn,
            dry_run: false,
            timeout: None,
            command: vec!["touch".to_owned(), "b.txt".to_owned()],
        })
        .expect("guard");
        let undid = undo(&UndoOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            to: report.snapshot_id,
            dry_run: true,
            force: false,
        })
        .expect("undo dry run");
        assert!(undid.dry_run);
        assert!(undid.actions.iter().any(|action| action == "delete b.txt"));
        assert!(workspace.join("b.txt").exists());
    }

    #[test]
    fn undo_force_restores_after_drift() {
        let root = scratch("force");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("a.txt"), "a").expect("a");
        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Warn,
            dry_run: false,
            timeout: None,
            command: vec!["touch".to_owned(), "b.txt".to_owned()],
        })
        .expect("guard");
        fs::write(workspace.join("b.txt"), "external edit").expect("drift");
        let err = undo(&UndoOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            to: report.snapshot_id.clone(),
            dry_run: false,
            force: false,
        })
        .expect_err("drift must refuse without force");
        assert!(err.starts_with("Drift:"), "{err}");
        let undid = undo(&UndoOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            to: report.snapshot_id,
            dry_run: false,
            force: true,
        })
        .expect("forced undo");
        assert!(!undid.drift.is_empty());
        assert!(!workspace.join("b.txt").exists());
        assert_eq!(fs::read_to_string(workspace.join("a.txt")).unwrap(), "a");
    }

    #[test]
    fn engine_timeout_defaults_to_unbounded() {
        let engine = GuardEngine::new(None, Arc::new(Mutex::new(Vec::new())), None);
        assert!(engine.deadline().expect("deadline").is_none());
    }

    #[test]
    fn engine_timeout_applies_configured_budget() {
        let engine = GuardEngine::new(
            None,
            Arc::new(Mutex::new(Vec::new())),
            Some(Duration::from_millis(250)),
        );
        assert!(engine.deadline().expect("deadline").is_some());
    }

    #[test]
    fn guard_timeout_option_is_enforced() {
        let root = scratch("timeout");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("a.txt"), "a").expect("a");
        let started = Instant::now();
        let err = guard(&GuardOptions {
            workspace: Some(workspace),
            state_dir: Some(state),
            mode: GuardMode::Warn,
            dry_run: false,
            timeout: Some(Duration::from_millis(700)),
            command: vec!["sh".to_owned(), "-c".to_owned(), "sleep 5".to_owned()],
        })
        .expect_err("timeout must fail");
        assert!(err.contains("timeout"), "{err}");
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[cfg(unix)]
    #[test]
    fn undo_restores_symlinks_and_targets_without_following() {
        let outside = scratch("symlink-outside");
        let outside_file = outside.join("secret.txt");
        fs::write(&outside_file, "outside").expect("outside");

        let root = scratch("symlink-undo");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::write(workspace.join("target.txt"), "original").expect("target");
        std::os::unix::fs::symlink("target.txt", workspace.join("link.txt")).expect("link");

        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Warn,
            dry_run: false,
            timeout: None,
            command: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                format!(
                    "printf changed > target.txt; rm link.txt; ln -s {} link.txt",
                    outside_file.display()
                ),
            ],
        })
        .expect("guard");
        assert_eq!(
            fs::read_link(workspace.join("link.txt")).expect("changed link"),
            outside_file
        );
        assert_eq!(
            fs::read_to_string(workspace.join("target.txt")).expect("changed target"),
            "changed"
        );

        undo(&UndoOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state),
            to: report.snapshot_id,
            dry_run: false,
            force: false,
        })
        .expect("undo");
        assert!(fs::symlink_metadata(workspace.join("link.txt"))
            .expect("restored link")
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read_link(workspace.join("link.txt")).expect("restored link target"),
            PathBuf::from("target.txt")
        );
        assert_eq!(
            fs::read_to_string(workspace.join("target.txt")).expect("restored target"),
            "original"
        );
        assert_eq!(
            fs::read_to_string(&outside_file).expect("outside"),
            "outside"
        );
    }

    #[cfg(unix)]
    #[test]
    fn undo_restores_byte_identical_content_and_mode() {
        use std::os::unix::fs::PermissionsExt;
        let root = scratch("bytes");
        let workspace = root.join("ws");
        let state = root.join("state");
        fs::create_dir_all(&workspace).expect("workspace");
        let original = vec![0_u8, 255, 1, 2, 3, 128, 64];
        let blob = workspace.join("blob.bin");
        fs::write(&blob, &original).expect("blob");
        fs::set_permissions(&blob, fs::Permissions::from_mode(0o640)).expect("mode");
        let report = guard(&GuardOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            mode: GuardMode::Warn,
            dry_run: false,
            timeout: None,
            command: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "printf changed > blob.bin; chmod 777 blob.bin".to_owned(),
            ],
        })
        .expect("guard");
        assert_ne!(fs::read(&blob).expect("changed bytes"), original);
        assert_eq!(
            fs::metadata(&blob).expect("mode").permissions().mode() & 0o7777,
            0o777
        );
        undo(&UndoOptions {
            workspace: Some(workspace.clone()),
            state_dir: Some(state.clone()),
            to: report.snapshot_id,
            dry_run: false,
            force: false,
        })
        .expect("undo");
        assert_eq!(fs::read(&blob).expect("restored bytes"), original);
        assert_eq!(
            fs::metadata(&blob).expect("mode").permissions().mode() & 0o7777,
            0o640
        );
    }
}
