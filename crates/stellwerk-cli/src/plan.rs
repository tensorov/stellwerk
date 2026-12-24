//! Plan surface: goal → dialogue with the current model → draft → explicit claim
//! by a human.
//!
//! Boundaries of this step:
//!
//! * Controlling model **does not receive** raw bash/edit/write. Its configuration
//!   (`PLANNER_CONFIG_JSON`) disables all tools; transport sends it
//!   `opencode` through `OPENCODE_CONFIG`, without touching the owner's project configuration.
//! * Model **does not approve the plan**. «The plan is approved» in the mouth of the model — text;
//!   approval exists only as `PlanSession::approve()` on person press.
//! * Build **not executed**: no executor (N2-00h3b), and this is explicitly named
//!   (`build_hint`), but not illustrated. Access to execution is already
//!   checked in substance (`build_request`): unapproved plan, foreign snapshot and plan,
//!   made without transport, rejected here.
//!
//! Clean parts (`parse_reply`, `PlanSession`, `render_plan`, configuration)
//! checked without TTY and without network (`tests/plan.rs`). Terminal and process model
//! live only in `run_plan_tui` and `LiveTransport`.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

use clap::ValueEnum;
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::build_runner::{self, BuildOutcome, BuildRun};
use crate::host_model::ModelConfig;
use crate::planner_host::PlannerHost;
use stellwerk_task::m5::model_backend::HttpBackend;
use stellwerk_task::m5::secrets::{read_token_outside, TokenProxy};

/// Agent name in the transport configuration.
pub const PLANNER_AGENT: &str = "stellwerk-planner";

/// Scheduler model. The only active route of this environment to DeepSeek;
/// Pi 0.87 does not know this provider at all (`pi auth check --provider deepseek`
/// → `not_ready`)], therefore OpenCode was chosen instead of Pi RPC.
pub const PLANNER_MODEL: &str = "opencode/deepseek-v4.1-flash-free";

/// Address and model for mode `host`. Confirmed by owner; bare is sent in the body
/// id — prefix `neuraldeep/` This is a Pi route, not a field of an OpenAI-compatible API.
pub const HOST_BASE_URL: &str = "https://api.neuraldeep.ru/v1";
pub const HOST_MODEL_ID: &str = "qwen3.6-unlim-xl-noreason";

/// Literal reason why Build is unavailable in this slice. This is not a placeholder:
/// nor `model transport` (N2-00), nor blocking pre-execution authorization
/// Tools initiated by the model are not built.
/// What actually happens with Build on this screen. The text depends on the stage, because
/// «unavailable» stopped being true after N2-00h3d, and the promise «launched» until the run —
/// Lie of the same kind.
fn build_hint(stage: Stage) -> &'static str {
    match stage {
        Stage::Approved => {
            "Build: b — start (agent runs in a copy of the tree; writes and shell are forbidden by policy)"
        }
        Stage::Building => "Build: run in progress",
        _ => "Build: approve the plan first (a), then b",
    }
}

/// Scheduler configuration for `opencode`: agent without mutating, executing, and network tools. The only enabled tool is scoped
/// left in place for convenience, as the free-tier environment gateway `read`.
///
/// `read` is not for convenience, but because the free-tier environment gateway
/// rejects the request, which has no remaining read-family tool:
/// `{"tools": {"bash": false, ...}}` with disabled `read` gives
/// `403 FreeTierError: can only be used from within OpenCode`, and the configuration with
/// one `read` — is accepted. The invariant «no raw bash/edit/write» is preserved:
/// `bash`, `edit`, `write`, `patch`, `task`, `webfetch` disabled, and `read`
/// limited by the working directory (requests outside of it return tool error).
pub const PLANNER_CONFIG_JSON: &str = r#"{
  "$schema": "https://opencode.ai/config.json",
  "agent": {
    "stellwerk-planner": {
      "description": "Stellwerk planner: scoped read-only inspection; no mutation, exec, or network.",
      "model": "opencode/deepseek-v4.1-flash-free",
      "tools": {
        "bash": false, "edit": false, "write": false, "read": true,
        "glob": false, "grep": false, "list": false, "patch": false,
        "webfetch": false, "task": false, "todowrite": false
      }
    }
  }
}"#;

/// Scheduler mode. `Host` — our transport, `Opencode` — prompt debugging path: going through it
/// passes by the gate and budget, so Build will not accept it (00h3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum PlannerMode {
    #[default]
    Host,
    Opencode,
}

impl PlannerMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Opencode => "opencode",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "host" => Some(Self::Host),
            "opencode" => Some(Self::Opencode),
            _ => None,
        }
    }
}

/// Which mode is active and should it be recorded in the session.
///
/// The recorded mode is older than the flag: the approved plan should not change its origin when
/// rebooting — otherwise Build would get a plan about which it cannot say how it was made.
/// Unknown record — refusal, not "will do for host".
pub fn resolve_mode(
    recorded: Option<&str>,
    requested: PlannerMode,
) -> Result<(PlannerMode, bool), String> {
    match recorded {
        None => Ok((requested, true)),
        Some(text) => PlannerMode::parse(text)
            .map(|mode| (mode, false))
            .ok_or_else(|| format!("session records unknown planner `{text}`")),
    }
}

/// As the mode is named by a person. Absence of record — separate state.
pub fn describe_planner(recorded: Option<&str>) -> String {
    match recorded {
        None => "not recorded".to_string(),
        Some("host") => "host (our transport)".to_string(),
        Some("opencode") => "opencode — outside the transport".to_string(),
        Some(other) => format!("unknown mode `{other}`"),
    }
}

/// Draft of the plan in terms of step 2: goal, allowable changes, acceptance criteria,
/// checks, executor limitations. Fields without `Default`: absence of a field — this
/// is a state that is supposed to be visible, not the default value (Law 6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanDraft {
    pub goal: String,
    pub allowed_changes: Vec<String>,
    pub acceptance: Vec<String>,
    pub checks: Vec<String>,
    pub constraints: Vec<String>,
}

/// Dialog replication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Turn {
    User(String),
    Model(String),
}

/// Planning session: is saved to disk entirely, so after a new opening
/// TUI were visible and dialog, and draft, and fact claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanSession {
    pub repo: String,
    pub snapshot: String,
    pub goal: Option<String>,
    pub turns: Vec<Turn>,
    pub draft: Option<PlanDraft>,
    pub summary: Option<String>,
    /// It grows on each change of goal or draft. Claim is bound to
    /// a specific version value — therefore, a change after claim again
    /// requires a person.
    pub version: u64,
    pub approved_version: Option<u64>,
    /// SHA-256 of the canonical text of the claimed plan. Separate from `version`:
    /// the counter, it catches the change through API, digest — the change of text around the counter.
    /// `#[serde(default)]` needed for old `session.json` without field: absence
    /// means 'text-bound claims are not present', so the person is still
    /// they will ask, not silently consider the plan approved.
    #[serde(default)]
    pub approved_digest: Option<String>,
    /// Mode in which the plan was obtained. `None` — record is missing (old session), and this is not
    /// the same as `host`: origin is unknown, not 'our transport'.
    #[serde(default)]
    pub planner: Option<String>,
}

impl PlanSession {
    pub fn new(repo: &str, snapshot: &str) -> Self {
        Self {
            repo: repo.to_string(),
            snapshot: snapshot.to_string(),
            goal: None,
            turns: Vec::new(),
            draft: None,
            summary: None,
            version: 0,
            approved_version: None,
            approved_digest: None,
            planner: None,
        }
    }

    pub fn set_goal(&mut self, goal: &str) {
        self.goal = Some(goal.to_string());
        self.version += 1;
    }

    pub fn push_turn(&mut self, turn: Turn) {
        self.turns.push(turn);
    }

    /// New draft — new version. This is exactly what makes 'the plan changed after
    /// "claim" is distinct from "the same plan".
    pub fn set_draft(&mut self, draft: PlanDraft, summary: String) {
        self.draft = Some(draft);
        self.summary = Some(summary);
        self.version += 1;
    }

    pub fn approve(&mut self) {
        self.approved_version = Some(self.version);
        self.approved_digest = self.plan_digest();
    }

    /// Canonical text of the plan — what a person claims. Field order
    /// is fixed, absence of summary is explicitly named (`<no>`), not empty
    /// line: absence - state (Law 6). `None` — no plan.
    fn plan_text(&self) -> Option<String> {
        let draft = self.draft.as_ref()?;
        let mut out = String::new();
        out.push_str("summary: ");
        out.push_str(self.summary.as_deref().unwrap_or("<none>"));
        out.push('\n');
        out.push_str("goal: ");
        out.push_str(&draft.goal);
        out.push('\n');
        for (label, items) in [
            ("allowed_changes", &draft.allowed_changes),
            ("acceptance", &draft.acceptance),
            ("checks", &draft.checks),
            ("constraints", &draft.constraints),
        ] {
            out.push_str(label);
            out.push_str(":\n");
            for item in items {
                out.push_str("- ");
                out.push_str(item);
                out.push('\n');
            }
        }
        Some(out)
    }

    /// Digest of canonical text of the plan; `None` — no plan.
    pub fn plan_digest(&self) -> Option<String> {
        let text = self.plan_text()?;
        let mut hasher = Sha256::new();
        hasher.update(text.as_bytes());
        Some(format!("{:x}", hasher.finalize()))
    }

    /// Binds the claim to the tree: if the snapshot has changed - the claim is discarded.
    pub fn reconcile_snapshot(&mut self, current: &str) {
        if self.snapshot != current {
            self.snapshot = current.to_string();
            if self.draft.is_some() {
                self.version += 1;
            }
        }
    }

    pub fn approval_required(&self) -> bool {
        self.approved_version != Some(self.version) || self.approved_digest != self.plan_digest()
    }

    pub fn is_approved(&self) -> bool {
        self.draft.is_some() && !self.approval_required()
    }
}

/// Execution request: what is allowed to do. Fields are closed, one constructor —
/// The request cannot be compiled around the checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildRequest {
    pub goal: String,
    pub allowed_changes: Vec<String>,
    pub acceptance: Vec<String>,
    pub checks: Vec<String>,
}

/// Why the execution is not allowed. Each reason is a separate option: "no one has claimed",
/// "the plan is regulated after the claim", "the tree has shifted", "the origin is not recorded",
/// "the plan was made outside the transport" — these are different responses, and they cannot be merged into one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildRefusal {
    NoPlan,
    Unapproved { version: u64, approved: Option<u64> },
    DigestChanged { version: u64 },
    SnapshotDrift { planned: String, current: String },
    PlannerNotRecorded,
    PlannerBypassedTransport { recorded: String },
    PlannerUnknown { recorded: String },
}

impl std::fmt::Display for BuildRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPlan => write!(f, "no plan: an approved plan is executed, not an intention"),
            Self::Unapproved { version, approved } => match approved {
                Some(approved) => write!(
                    f,
                    "plan not approved: version {version}, approved version {approved}"
                ),
                None => write!(f, "plan not approved: version {version}, no approval"),
            },
            Self::DigestChanged { version } => write!(
                f,
                "approval is not bound to the current plan text (version {version}): the text changed \
                 while bypassing the version counter — approve again"
            ),
            Self::SnapshotDrift { planned, current } => write!(
                f,
                "the plan was approved for snapshot {planned}, but the repository is at {current}: the executor \
                 would receive a different tree"
            ),
            Self::PlannerNotRecorded => write!(
                f,
                "plan provenance not recorded: unknown whether it was made by our transport"
            ),
            Self::PlannerBypassedTransport { recorded } => write!(
                f,
                "plan was made outside the transport (`{recorded}`): such a plan is not allowed to execute"
            ),
            Self::PlannerUnknown { recorded } => write!(
                f,
                "unknown provenance recorded `{recorded}`: neither host nor opencode"
            ),
        }
    }
}

/// Can this plan be executed. Pure function: snapshot is passed as an argument, therefore
/// Checked without repository and without disk.
pub fn build_request(
    session: &PlanSession,
    current_snapshot: &str,
) -> Result<BuildRequest, BuildRefusal> {
    let Some(draft) = session.draft.as_ref() else {
        return Err(BuildRefusal::NoPlan);
    };
    if session.approved_version != Some(session.version) {
        return Err(BuildRefusal::Unapproved {
            version: session.version,
            approved: session.approved_version,
        });
    }
    // Digest catches what the version counter skipped: text rules through API.
    if session.approved_digest != session.plan_digest() {
        return Err(BuildRefusal::DigestChanged {
            version: session.version,
        });
    }
    if session.snapshot != current_snapshot {
        return Err(BuildRefusal::SnapshotDrift {
            planned: session.snapshot.clone(),
            current: current_snapshot.to_string(),
        });
    }
    match session.planner.as_deref() {
        Some("host") => {}
        Some("opencode") => {
            return Err(BuildRefusal::PlannerBypassedTransport {
                recorded: "opencode".to_string(),
            })
        }
        Some(other) => {
            return Err(BuildRefusal::PlannerUnknown {
                recorded: other.to_string(),
            })
        }
        None => return Err(BuildRefusal::PlannerNotRecorded),
    }
    Ok(BuildRequest {
        goal: draft.goal.clone(),
        allowed_changes: draft.allowed_changes.clone(),
        acceptance: draft.acceptance.clone(),
        checks: draft.checks.clone(),
    })
}

/// Parsed model response. `Unrecognized` — separate state, not «plan to
/// default»: guessing the meaning of the response would mean replacing the absence of a solution
/// solution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Question { text: String },
    Plan { draft: PlanDraft, summary: String },
    Unrecognized { raw: String },
}

/// Analysis of the model's response. The plan or question should come as a single JSON object; it
/// may be wrapped in prose, so we take the first `{` and last `}`.
pub fn parse_reply(raw: &str) -> Reply {
    let Some(value) = extract_json(raw) else {
        return Reply::Unrecognized {
            raw: raw.to_string(),
        };
    };
    match value.get("kind").and_then(serde_json::Value::as_str) {
        Some("question") => match value.get("text").and_then(serde_json::Value::as_str) {
            Some(text) => Reply::Question {
                text: text.to_string(),
            },
            None => Reply::Unrecognized {
                raw: raw.to_string(),
            },
        },
        Some("plan") => match plan_from_json(&value) {
            Some((draft, summary)) => Reply::Plan { draft, summary },
            None => Reply::Unrecognized {
                raw: raw.to_string(),
            },
        },
        _ => Reply::Unrecognized {
            raw: raw.to_string(),
        },
    }
}

fn extract_json(raw: &str) -> Option<serde_json::Value> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    let candidate = raw.get(start..=end)?;
    serde_json::from_str(candidate).ok()
}

fn plan_from_json(value: &serde_json::Value) -> Option<(PlanDraft, String)> {
    let summary = value.get("summary").and_then(serde_json::Value::as_str)?;
    let draft = PlanDraft {
        goal: value
            .get("goal")
            .and_then(serde_json::Value::as_str)?
            .to_string(),
        allowed_changes: path_list(value, "allowed_changes")?,
        acceptance: string_list(value, "acceptance")?,
        checks: string_list(value, "checks")?,
        constraints: string_list(value, "constraints")?,
    };
    Some((draft, summary.to_string()))
}

/// Element `allowed_changes` — path. The model sometimes sends an object `{file, change}`;
/// `file` and there is a path, and `change` — prose for a human, not for scope. Any other
/// form (no `file`, not a string) — refusal of parsing, not a guess.
fn path_list(value: &serde_json::Value, key: &str) -> Option<Vec<String>> {
    let array = value.get(key)?.as_array()?;
    array
        .iter()
        .map(|item| match item {
            serde_json::Value::String(path) => Some(path.clone()),
            serde_json::Value::Object(object) => object
                .get("file")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            _ => None,
        })
        .collect()
}

fn string_list(value: &serde_json::Value, key: &str) -> Option<Vec<String>> {
    let array = value.get(key)?.as_array()?;
    array
        .iter()
        .map(|item| item.as_str().map(str::to_string))
        .collect()
}

/// Unparsed model response — evidence, not garbage: the screen truncates lines, and without a file
/// the reason for refusal cannot be set.
pub fn record_unparsed(repo: &Path, raw: &str) -> std::io::Result<PathBuf> {
    let path = repo.join(".stellwerk").join("plan").join("last-reply.txt");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, raw)?;
    Ok(path)
}

/// Path to the saved session inside the repository.
pub fn session_path(repo: &Path) -> PathBuf {
    repo.join(".stellwerk").join("plan").join("session.json")
}

pub fn save_session(path: &Path, session: &PlanSession) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("create plan dir `{}`: {e}", dir.display()))?;
    }
    let bytes = serde_json::to_vec_pretty(session).map_err(|e| format!("serialize plan: {e}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("write plan `{}`: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("replace plan `{}`: {e}", path.display()))
}

/// File absence — separate state (`Ok(None)`), non-empty session.
pub fn load_session(path: &Path) -> Result<Option<PlanSession>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("parse plan `{}`: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read plan `{}`: {e}", path.display())),
    }
}

/// Screen phase. States Build (`executing`, `check`) are absent
/// Conscious: Build is unavailable, and showing them would be an image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Goal,
    Asking,
    Answering,
    Review,
    Approved,
    Building,
    Failed,
    Cancelled,
}

/// Everything needed for pure rendering. Separate structure, not a long list
/// Arguments: Rendering is obligated to remain clean with a seam.
pub struct View<'a> {
    pub session: &'a PlanSession,
    pub stage: Stage,
    pub input: &'a str,
    pub model_text: &'a str,
    pub error: Option<&'a str>,
}

fn stage_label(stage: Stage) -> &'static str {
    match stage {
        Stage::Goal => "ready",
        Stage::Asking => "model answering",
        Stage::Answering => "awaiting human answer",
        Stage::Review => "draft",
        Stage::Approved => "approved",
        Stage::Building => "build in progress",
        Stage::Failed => "error",
        Stage::Cancelled => "cancelled",
    }
}

fn render_list(items: &[String]) -> String {
    if items.is_empty() {
        "—".to_string()
    } else {
        items.join("; ")
    }
}

/// Clean render: `View` → lines. No terminal, no network.
pub fn render_plan(view: &View<'_>) -> Vec<Line<'static>> {
    let session = view.session;
    let mut lines = vec![
        Line::from(Span::styled(
            "Stellwerk — change plan",
            Style::default().add_modifier(Modifier::BOLD),
        )),
        Line::from(format!("repo:     {}", session.repo)),
        Line::from(format!("snapshot: {}", session.snapshot)),
        Line::from(format!("stage:    {}", stage_label(view.stage))),
        Line::from(""),
    ];

    match &session.goal {
        Some(goal) => lines.push(Line::from(format!("goal: {goal}"))),
        None => lines.push(Line::from(Span::styled(
            "goal: — (enter a goal and press Enter)",
            Style::default().add_modifier(Modifier::DIM),
        ))),
    }

    if !session.turns.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "dialogue:",
            Style::default().add_modifier(Modifier::BOLD),
        )));
        for turn in session.turns.iter().rev().take(6).rev() {
            let (who, text) = match turn {
                Turn::User(text) => ("human", text),
                Turn::Model(text) => ("model", text),
            };
            lines.push(Line::from(format!("  {who}: {text}")));
        }
    }
    if !view.model_text.is_empty() {
        lines.push(Line::from(format!("  model (now): {}", view.model_text)));
    }

    if let Some(draft) = &session.draft {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "plan:",
            Style::default().add_modifier(Modifier::BOLD),
        )));
        if let Some(summary) = &session.summary {
            lines.push(Line::from(format!("  summary: {summary}")));
        }
        lines.push(Line::from(format!("  goal: {}", draft.goal)));
        lines.push(Line::from(format!(
            "  allowed changes: {}",
            render_list(&draft.allowed_changes)
        )));
        lines.push(Line::from(format!(
            "  acceptance criteria:  {}",
            render_list(&draft.acceptance)
        )));
        lines.push(Line::from(format!(
            "  checks:               {}",
            render_list(&draft.checks)
        )));
        lines.push(Line::from(format!(
            "  constraints:          {}",
            render_list(&draft.constraints)
        )));
        let approved = session
            .approved_version
            .map_or_else(|| "—".to_string(), |v| v.to_string());
        lines.push(Line::from(format!(
            "  version: {} / approved: {}",
            session.version, approved
        )));
        if session.approval_required() {
            lines.push(Line::from(Span::styled(
                "[ A ] approve this plan version (awaiting approval)",
                Style::default().add_modifier(Modifier::BOLD),
            )));
        } else {
            lines.push(Line::from(Span::styled(
                "[ approved by human ]",
                Style::default().add_modifier(Modifier::BOLD),
            )));
        }
    }

    lines.push(Line::from(""));
    match view.stage {
        Stage::Goal => lines.push(Line::from(format!("> {}", view.input))),
        Stage::Answering => lines.push(Line::from(format!("answer> {}", view.input))),
        Stage::Asking => lines.push(Line::from(Span::styled(
            "model is answering… (Esc — cancel)",
            Style::default().add_modifier(Modifier::DIM),
        ))),
        Stage::Building => lines.push(Line::from(Span::styled(
            "agent is working in a copy of the tree… (run cannot be cancelled)",
            Style::default().add_modifier(Modifier::DIM),
        ))),
        _ => {}
    }

    if let Some(err) = view.error {
        lines.push(Line::from(Span::styled(
            format!("error: {err}"),
            Style::default().add_modifier(Modifier::BOLD),
        )));
    }

    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!(
            "model turns: {}",
            describe_planner(session.planner.as_deref())
        ),
        Style::default().add_modifier(Modifier::DIM),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        build_hint(view.stage),
        Style::default().add_modifier(Modifier::DIM),
    )));
    lines
}

/// Transport event: text model, rejection or request completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportEvent {
    Text(String),
    Failed(String),
    Finished { session: Option<String> },
}

/// Prompt scheduler. Strict JSON conversion + explicit "no tools" +
/// prohibition of making a claim.
pub fn build_prompt(session: &PlanSession) -> String {
    let mut prompt = String::new();
    prompt.push_str(
        "You are the Stellwerk planner. You cannot read the repository, edit files, \
         run commands, or access the network: the working directory is empty. Plan strictly \
         from the text below.\n\n",
    );
    prompt.push_str(&format!("Repository: {}\n", session.repo));
    prompt.push_str(&format!("Snapshot (git HEAD): {}\n", session.snapshot));
    if let Some(goal) = &session.goal {
        prompt.push_str(&format!("Owner goal: {goal}\n"));
    }
    for turn in &session.turns {
        match turn {
            Turn::User(text) => prompt.push_str(&format!("Human: {text}\n")),
            Turn::Model(text) => prompt.push_str(&format!("You: {text}\n")),
        }
    }
    prompt.push_str(
        "\nReply with STRICTLY one JSON object, no markdown.\n\
         If data is missing — ask exactly one question:\n\
         {\"kind\":\"question\",\"text\":\"...\"}\n\
         If data is sufficient — return a plan:\n\
         {\"kind\":\"plan\",\"summary\":\"...\",\"goal\":\"...\",\"allowed_changes\":[...],\
         \"acceptance\":[...],\"checks\":[...],\"constraints\":[...]}\n\
         allowed_changes — only paths as strings (for example \"src/lib.rs\"), no objects\
         and no descriptions: what exactly is edited is stated in summary.\n\
         You DO NOT approve the plan: a human does the approval.\n",
    );
    prompt
}

/// Where does the model's turn go. Two implementations of one behavior; the choice is recorded in the session, and not
/// guessed by the environment.
enum Channel {
    Opencode {
        child: Option<Child>,
        scratch: PathBuf,
    },
    Host {
        planner: Option<std::sync::Arc<PlannerHost>>,
        scratch: PathBuf,
    },
}

/// Live transport to the model.
pub struct LiveTransport {
    channel: Channel,
}

impl LiveTransport {
    /// Mode `opencode`: child process, as it was before 00h2a.
    pub fn new(scratch: PathBuf) -> Self {
        Self {
            channel: Channel::Opencode {
                child: None,
                scratch,
            },
        }
    }

    pub fn with_mode(mode: PlannerMode, scratch: PathBuf) -> Self {
        match mode {
            PlannerMode::Opencode => Self::new(scratch),
            PlannerMode::Host => Self {
                channel: Channel::Host {
                    planner: None,
                    scratch,
                },
            },
        }
    }

    /// Starts the request. Returns the event receiver; reading is done in a separate
    /// thread, so TUI won't freeze.
    pub fn ask(&mut self, prompt: &str) -> Result<Receiver<TransportEvent>, String> {
        match &mut self.channel {
            Channel::Opencode { child, scratch } => {
                let config = write_planner_config(scratch)?;
                let mut process = Command::new("opencode")
                    .args([
                        "run",
                        "--pure",
                        "--format",
                        "json",
                        "--agent",
                        PLANNER_AGENT,
                    ])
                    .arg(prompt)
                    .env("OPENCODE_CONFIG", &config)
                    .current_dir(scratch)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| format!("spawn opencode: {e}"))?;
                let stdout = process
                    .stdout
                    .take()
                    .ok_or_else(|| "opencode did not provide stdout".to_string())?;
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    let reader = BufReader::new(stdout);
                    let mut session = None;
                    let mut failed = false;
                    for line in reader.lines() {
                        let Ok(line) = line else { break };
                        let Ok(value) = serde_json::from_str::<serde_json::Value>(&line) else {
                            continue;
                        };
                        if let Some(id) = value.get("sessionID").and_then(serde_json::Value::as_str)
                        {
                            session = Some(id.to_string());
                        }
                        match value.get("type").and_then(serde_json::Value::as_str) {
                            Some("text") => {
                                if let Some(text) = value
                                    .pointer("/part/text")
                                    .and_then(serde_json::Value::as_str)
                                {
                                    let _ = tx.send(TransportEvent::Text(text.to_string()));
                                }
                            }
                            Some("error") => {
                                let msg = match value
                                    .pointer("/error/data/message")
                                    .and_then(serde_json::Value::as_str)
                                {
                                    Some(text) => format!("model: {text}"),
                                    None => {
                                        "model returned an error without a description".to_string()
                                    }
                                };
                                failed = true;
                                let _ = tx.send(TransportEvent::Failed(msg));
                            }
                            _ => {}
                        }
                    }
                    if !failed {
                        let _ = tx.send(TransportEvent::Finished { session });
                    }
                });
                *child = Some(process);
                Ok(rx)
            }
            Channel::Host { planner, scratch } => {
                // Compiled once: repeated `bind` the same path gives `EADDRINUSE`, and
                // the second question in TUI would fall on even ground.
                let host = match planner {
                    Some(host) => std::sync::Arc::clone(host),
                    None => {
                        let (tx, rx) = mpsc::channel();
                        let built =
                            crate::host_model::ModelConfig::from_env(HOST_BASE_URL, HOST_MODEL_ID)
                                .map_err(crate::planner_host::PlannerError::Model)
                                .and_then(|config| PlannerHost::prepare(config, scratch, &[]));
                        match built {
                            Ok(host) => {
                                let host = std::sync::Arc::new(host);
                                *planner = Some(std::sync::Arc::clone(&host));
                                host
                            }
                            Err(why) => {
                                // A person sees the cause, TUI remains alive.
                                let _ = tx.send(TransportEvent::Failed(why.to_string()));
                                return Ok(rx);
                            }
                        }
                    }
                };
                let (tx, rx) = mpsc::channel();
                let prompt = prompt.to_owned();
                thread::spawn(move || match host.ask(&prompt) {
                    Ok(text) => {
                        let _ = tx.send(TransportEvent::Text(text));
                        let _ = tx.send(TransportEvent::Finished { session: None });
                    }
                    Err(why) => {
                        let _ = tx.send(TransportEvent::Failed(why.to_string()));
                    }
                });
                Ok(rx)
            }
        }
    }

    /// Stops the request: kills and consumes the process. Idempotent.
    ///
    /// For the mode `host` Cancellation is not supported: the stream is allowed to be refined to `TURN_TIMEOUT` (120 with),
    /// The receiver is discarded and a late response will not update anyone. This is recorded
    /// here, not issued for the network call's stop.
    pub fn cancel(&mut self) {
        if let Channel::Opencode { child, .. } = &mut self.channel {
            if let Some(mut process) = child.take() {
                let _ = process.kill();
                let _ = process.wait();
            }
        }
    }
}

fn write_planner_config(scratch: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(scratch)
        .map_err(|e| format!("create scratch `{}`: {e}", scratch.display()))?;
    let path = scratch.join("stellwerk-planner.json");
    std::fs::write(&path, PLANNER_CONFIG_JSON).map_err(|e| format!("write planner config: {e}"))?;
    Ok(path)
}

/// Repository snapshot. The absence of git is "no snapshot," not an empty line.
fn git_head(repo: &Path) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "HEAD"])
        .output();
    match out {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).trim().to_string(),
        _ => "no snapshot (git rev-parse failed)".to_string(),
    }
}

/// Screen state of the plan, which the event loop owns.
struct PlanUi {
    stage: Stage,
    input: String,
    model_text: String,
    error: Option<String>,
    pending: Option<Receiver<TransportEvent>>,
    build: Option<Receiver<Result<BuildOutcome, String>>>,
}

/// Backend for the run. The token is read here and only here: under the roots, which the agent
/// sees from the sandbox, it cannot be, otherwise the proxy bypasses by reading the file.
pub fn build_backend_at_url(
    base_url: &str,
    model_id: &str,
    token_path: &Path,
) -> Result<HttpBackend, String> {
    let name = token_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("token");
    let token = read_token_outside(token_path, &build_runner::sandbox_roots(), name)
        .map_err(|why| format!("token {}: {why}", token_path.display()))?;
    HttpBackend::new(base_url, model_id, TokenProxy::new(token))
        .map_err(|why| format!("backend: {why}"))
}

pub fn build_backend_at(token_path: &Path) -> Result<HttpBackend, String> {
    build_backend_at_url(HOST_BASE_URL, HOST_MODEL_ID, token_path)
}

/// Picks up the backend by explicit address and model. The token path can be passed
/// separately; without it, the same `XDG_CONFIG_HOME`/`HOME`-contract, that
/// and the scheduler.
pub fn build_backend_for(
    base_url: &str,
    model_id: &str,
    token_path: Option<&Path>,
) -> Result<HttpBackend, String> {
    let path = match token_path {
        Some(path) => path.to_path_buf(),
        None => ModelConfig::from_env(base_url, model_id)
            .map_err(|why| format!("configuration: {why}"))?
            .token_path()
            .to_path_buf(),
    };
    build_backend_at_url(base_url, model_id, &path)
}

pub fn build_backend() -> Result<HttpBackend, String> {
    let config = ModelConfig::from_env(HOST_BASE_URL, HOST_MODEL_ID)
        .map_err(|why| format!("configuration: {why}"))?;
    build_backend_at(config.token_path())
}

fn pi_program() -> Result<PathBuf, String> {
    if let Some(path) = std::env::var_os("PI_BIN") {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::var_os("HOME").ok_or("HOME is not set and PI_BIN is not set")?;
    Ok(PathBuf::from(home).join(".pi/agent/bin/pi"))
}

/// Launch the run in a separate thread. The backend is built before the thread: 'no token' — this
/// is a refusal to start, not a failed build, and they cannot be confused.
fn start_build(repo: &str, request: BuildRequest, ui: &mut PlanUi) -> Result<(), String> {
    let extension = std::env::var_os("STELLWERK_PI_EXTENSION")
        .map(PathBuf::from)
        .ok_or("STELLWERK_PI_EXTENSION is not set (path to stellwerk_transport.ts)")?;
    let pi = pi_program()?;
    let backend = build_backend()?;
    let root = std::env::temp_dir().join(format!("stellwerk-build-{}", std::process::id()));
    let repo = PathBuf::from(repo);
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let run = BuildRun {
            request: &request,
            repo: &repo,
            root: &root,
            extension: &extension,
            pi: &pi,
        };
        let _ = tx.send(build_runner::run_build(run, &backend));
    });
    ui.build = Some(rx);
    Ok(())
}

fn is_ctrl_c(key: &KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c')
}

fn apply_reply(session: &mut PlanSession, reply: Reply, ui: &mut PlanUi) {
    match reply {
        Reply::Question { text } => {
            session.push_turn(Turn::Model(text));
            ui.stage = Stage::Answering;
        }
        Reply::Plan { draft, summary } => {
            session.push_turn(Turn::Model(summary.clone()));
            session.set_draft(draft, summary);
            ui.stage = Stage::Review;
        }
        Reply::Unrecognized { raw } => {
            let repo = PathBuf::from(&session.repo);
            ui.error = Some(match record_unparsed(&repo, &raw) {
                Ok(path) => format!(
                    "model replied in the wrong format; full reply: {}",
                    path.display()
                ),
                // The screen cuts off lines, so there are no evidence files; if the file is not
                // recorded, it should be named, not printed the cut-off response.
                Err(error) => {
                    format!("model replied in the wrong format; reply not saved: {error}")
                }
            });
            ui.stage = Stage::Failed;
        }
    }
}

/// One line explaining what Build decided. Carries all four facts at once: decision
/// authentication (`verdict_name`)], number of model steps, gate solution and agent response.
/// Empty response is named as a separate state, not as an empty suffix: "agent nothing"]
/// "said" — fact, different from success.
pub fn build_status(outcome: &BuildOutcome) -> String {
    let verdict = crate::verdict_name(&outcome.decision);
    let gate = build_runner::gate_summary(&outcome.gate);
    let answer = build_runner::answer_text(&outcome.output);
    let text = if answer.is_empty() {
        "empty agent reply".to_string()
    } else {
        answer
    };
    format!(
        "Build: verdict: {verdict} · model turns {} · gate: {gate} · output: {text}",
        outcome.model_turns
    )
}

impl PlanUi {
    fn start(
        &mut self,
        session: &PlanSession,
        transport: &mut LiveTransport,
    ) -> Result<(), String> {
        if self.pending.is_some() {
            return Ok(());
        }
        self.model_text.clear();
        self.error = None;
        let prompt = build_prompt(session);
        let rx = transport.ask(&prompt)?;
        self.pending = Some(rx);
        self.stage = Stage::Asking;
        Ok(())
    }

    /// Run result comes once: the flow either responded or disappeared. Disappearance —
    /// is also a response, and it differs from empty output.
    fn drain_build(&mut self) {
        let Some(rx) = self.build.as_ref() else {
            return;
        };
        let received = match rx.try_recv() {
            Ok(value) => value,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err("build thread disappeared without a reply".to_string())
            }
        };
        self.build = None;
        match received {
            Ok(outcome) => {
                self.error = Some(build_status(&outcome));
                self.stage = Stage::Approved;
            }
            Err(why) => {
                self.error = Some(format!("Build failed: {why}"));
                self.stage = Stage::Failed;
            }
        }
    }

    fn drain(
        &mut self,
        session: &mut PlanSession,
        transport: &mut LiveTransport,
        path: &Path,
    ) -> Result<(), String> {
        let Some(rx) = &self.pending else {
            return Ok(());
        };
        let mut finished = false;
        loop {
            match rx.try_recv() {
                Ok(TransportEvent::Text(text)) => self.model_text.push_str(&text),
                Ok(TransportEvent::Failed(message)) => {
                    self.error = Some(message);
                    self.stage = Stage::Failed;
                    finished = true;
                }
                Ok(TransportEvent::Finished { .. }) => finished = true,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = true;
                    break;
                }
            }
        }
        if finished {
            self.pending = None;
            transport.cancel();
            if self.stage != Stage::Failed {
                let reply = parse_reply(&self.model_text);
                apply_reply(session, reply, self);
            }
            save_session(path, session)?;
        }
        Ok(())
    }
}

/// Entrance point of the subcommand `stellwerk plan <repo>`. Holds the terminal and loop
/// events; drawing is taken from clean `render_plan`.
pub fn run_plan_tui(repo: &Path, requested: PlannerMode) -> Result<(), String> {
    let snapshot = git_head(repo);
    let path = session_path(repo);
    let mut session = load_session(&path)?
        .unwrap_or_else(|| PlanSession::new(&repo.display().to_string(), &snapshot));
    session.reconcile_snapshot(&snapshot);
    let (mode, record) = resolve_mode(session.planner.as_deref(), requested)?;
    if record {
        session.planner = Some(mode.as_str().to_owned());
        save_session(&path, &session)?;
    }
    let scratch = std::env::temp_dir().join(format!("stellwerk-plan-{}", std::process::id()));
    let mut transport = LiveTransport::with_mode(mode, scratch);

    let mut terminal = crate::tui::enter()?;
    let result = plan_loop(&mut terminal, &path, &mut session, &mut transport);
    transport.cancel();
    let restored = crate::tui::leave(&mut terminal);
    result.and(restored)
}

fn initial_stage(session: &PlanSession) -> Stage {
    if session.is_approved() {
        Stage::Approved
    } else if session.draft.is_some() {
        Stage::Review
    } else {
        Stage::Goal
    }
}

fn plan_loop(
    terminal: &mut ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>,
    path: &Path,
    session: &mut PlanSession,
    transport: &mut LiveTransport,
) -> Result<(), String> {
    let mut ui = PlanUi {
        stage: initial_stage(session),
        input: String::new(),
        model_text: String::new(),
        error: None,
        pending: None,
        build: None,
    };

    loop {
        terminal
            .draw(|frame| {
                frame.render_widget(
                    Paragraph::new(render_plan(&View {
                        session,
                        stage: ui.stage,
                        input: &ui.input,
                        model_text: &ui.model_text,
                        error: ui.error.as_deref(),
                    })),
                    frame.area(),
                );
            })
            .map_err(|e| format!("draw: {e}"))?;

        if event::poll(Duration::from_millis(80)).map_err(|e| format!("poll: {e}"))? {
            if let Event::Key(key) = event::read().map_err(|e| format!("read: {e}"))? {
                if key.kind == KeyEventKind::Press {
                    if is_ctrl_c(&key) {
                        break;
                    }
                    handle_key(&key, &mut ui, session, transport, path)?;
                }
            }
        }

        ui.drain(session, transport, path)?;
        ui.drain_build();
    }
    Ok(())
}

fn handle_key(
    key: &KeyEvent,
    ui: &mut PlanUi,
    session: &mut PlanSession,
    transport: &mut LiveTransport,
    path: &Path,
) -> Result<(), String> {
    match ui.stage {
        Stage::Goal | Stage::Answering => match key.code {
            KeyCode::Enter => {
                let text = std::mem::take(&mut ui.input);
                if !text.trim().is_empty() {
                    if ui.stage == Stage::Goal {
                        session.set_goal(&text);
                    }
                    session.push_turn(Turn::User(text));
                    ui.start(session, transport)?;
                    save_session(path, session)?;
                }
            }
            KeyCode::Backspace => {
                ui.input.pop();
            }
            KeyCode::Char(c) => ui.input.push(c),
            _ => {}
        },
        Stage::Asking => {
            if key.code == KeyCode::Esc {
                transport.cancel();
                ui.pending = None;
                ui.error = None;
                ui.stage = Stage::Cancelled;
            }
        }
        Stage::Review => match key.code {
            KeyCode::Char('a') => {
                session.approve();
                save_session(path, session)?;
                ui.stage = Stage::Approved;
            }
            KeyCode::Char('r') => ui.stage = Stage::Answering,
            _ => {}
        },
        Stage::Approved => {
            if key.code == KeyCode::Char('b') {
                let current = git_head(Path::new(&session.repo));
                match build_request(session, &current) {
                    Err(refusal) => ui.error = Some(format!("Build rejected: {refusal}")),
                    Ok(request) => match start_build(&session.repo, request, ui) {
                        // Neither "allowed" nor "started" is printed until the run
                        // the run has actually started: the backend is built synchronously and fails here.
                        Ok(()) => {
                            ui.error = None;
                            ui.stage = Stage::Building;
                        }
                        Err(why) => ui.error = Some(format!("Build not started: {why}")),
                    },
                }
            }
        }
        Stage::Building => {}
        Stage::Failed | Stage::Cancelled => {
            if key.code == KeyCode::Char('r') {
                ui.error = None;
                ui.stage = Stage::Answering;
            }
        }
    }
    Ok(())
}
