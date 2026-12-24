//! Approval — 'who to ask and where to put the question'. Runner decides 'can it be', and this
//! another question; a common file would mean that package 05 and this one cannot go parallel.
//!
//! Key requirement V4: 'prohibited by policy' and 'no one responded' must remain
//! different **and in the task status**, and in the flow. From here `StatusEffect` instead of simple
//! `TaskStatus` — see the "Signature Change" section `next_status`in the package.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::runner::CallVerdict;
use serde::{Deserialize, Serialize};
use stellwerk_core::contract::{Event, EventRisk, EventSource, PolicyLevel, RiskClass, TaskStatus};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{EventStore, StoreError, TaskStore};

pub const INBOX_ENV: &str = "STELLWERK_INBOX";
pub const DEFAULT_INBOX: &str = ".stellwerk/inbox";

#[derive(Debug, thiserror::Error)]
pub enum ApprovalError {
    /// Variable is defined, but is empty. This **not** is the same as the variable not being defined: empty
    /// string is almost always a typo, and silent reversion to the default path would have
    /// questions in the working directory.
    #[error("`{INBOX_ENV}` is set but empty: that is a typo, not an absent variable")]
    EmptyInboxEnv,
    #[error("could not work with the inbox: {0}")]
    Io(#[from] std::io::Error),
    /// the question is missing one of the required fields. `String::new()` would be silent
    /// value, but empty `run_id` would produce a file that cannot be linked to a run.
    #[error("the question is incomplete: {0}")]
    IncompleteRequest(&'static str),
}

/// What does the verdict do with the task status. Named type, not `Option`: `None` in this
/// project three times was a trap (F-10, F-30, `unwrap_or(R0)`), because
/// absence is read as "unknown", and here it is deliberate "leave as is".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusEffect {
    /// Verdict does not change the status; the one causing it does not write in the DB.
    Keep,
    /// Verdict requires a transition; the one causing it is verified with `can_transition_to` and writes.
    Transition(TaskStatus),
}

/// Question, waiting for a person. It is serialized when `park`, and risk goes on the line:
/// `ToolRisk` does not output `Serialize`, and change `permission.rs` packet cannot be changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRequest {
    pub run_id: String,
    pub task_id: String,
    pub tool: String,
    /// Digest of empty body, not the body itself: u `CallRequest` fields with arguments zero,
    /// and empty line would mean 'not counted' (Law 6).
    pub empty_args_digest: String,
    pub risk: ToolRisk,
    /// `L5Owner`: respond is the duty of the person with higher authority.
    pub answerable_by: PolicyLevel,
    pub window_hours: u32,
    /// RFC 3339 UTC.
    pub expires_at: String,
}

/// Response window: `R4` — 4h, everything else — 24h. Rule taken from `session.rs`
/// (`answer_window_secs`), to prevent the window from expanding between two places.
fn window_hours(risk: ToolRisk) -> u32 {
    match risk {
        ToolRisk::Classified(RiskClass::R4) => 4,
        ToolRisk::Classified(_) | ToolRisk::Unclassified => 24,
    }
}

/// Risk marker for JSON. Not `Debug`: on the wire there should be a readable class, otherwise
/// investigation reads `Classified(R3)` instead `R3`.
fn risk_label(risk: ToolRisk) -> String {
    match risk {
        // U `RiskClass` no serde-renaming, so the variant name is the tag
        // on the wire. Through serde, not through `Debug`: network form belongs to the type of
        // contract, not its debug print.
        ToolRisk::Classified(class) => serde_json::to_string(&class)
            .unwrap_or_else(|_| format!("{class:?}"))
            .trim_matches('"')
            .to_owned(),
        ToolRisk::Unclassified => "unclassified".to_owned(),
    }
}

pub fn request(run_id: &str, task_id: &str, tool: &str, risk: ToolRisk) -> ApprovalRequest {
    let window = window_hours(risk);
    let expires_at = rfc3339_utc(unix_secs().saturating_add(i64::from(window) * 3_600));
    ApprovalRequest {
        run_id: run_id.to_owned(),
        task_id: task_id.to_owned(),
        tool: tool.to_owned(),
        empty_args_digest: sha256_hex(b""),
        risk,
        answerable_by: PolicyLevel::L5Owner,
        window_hours: window,
        expires_at,
    }
}

/// Verdict mapping in effect. Pro **current** status does not know and should not know: only one
/// source — `status_of` from the caller (F-13), so it is not present and in the signature.
pub fn next_status(verdict: &CallVerdict, risk: ToolRisk) -> StatusEffect {
    match verdict {
        // R5 is irreversible: wait for a person on a question that the person will never be able to
        // allow — trap. `Unclassified` — question to ask no one.
        CallVerdict::Ask | CallVerdict::Suspended => {
            if matches!(
                risk,
                ToolRisk::Classified(RiskClass::R5) | ToolRisk::Unclassified
            ) {
                StatusEffect::Transition(TaskStatus::Failed)
            } else {
                StatusEffect::Transition(TaskStatus::Suspended)
            }
        }
        CallVerdict::Deny { .. } => StatusEffect::Transition(TaskStatus::Failed),
        CallVerdict::Allow => StatusEffect::Keep,
    }
}

/// Catalog of questions. Absence of value and its empty value are different cases, and
/// difference must be preserved: empty string is almost always a typo, while silent
/// rollback on default path would send questions to the working catalog.
///
/// Global environment function does not read: value is passed to the caller (the
/// entry point of the application). Reading `std::env` did the behavior come from the library
/// depends on the overall state of the process, and this is a source of race conditions.
pub fn inbox_dir(configured: Option<&str>) -> Result<PathBuf, ApprovalError> {
    match configured {
        Some(value) if value.trim().is_empty() => Err(ApprovalError::EmptyInboxEnv),
        Some(value) => Ok(PathBuf::from(value)),
        None => Ok(PathBuf::from(DEFAULT_INBOX)),
    }
}

#[derive(Serialize)]
struct Parked<'a> {
    run_id: &'a str,
    task_id: &'a str,
    tool: &'a str,
    empty_args_digest: &'a str,
    risk: String,
    answerable_by: PolicyLevel,
    window_hours: u32,
    expires_at: &'a str,
}

/// puts the question in `<inbox>/<run_id>.json`. The file name is from `run_id`, so two questions
/// of one run are different, and questions from different runs do not divide the file. Returns
/// SHA-256 hash of exactly those bytes that lay on the disk: resolution is verified with what
/// is actually written, not with the representation that no one has seen.
pub fn park(request: &ApprovalRequest, inbox: &Path) -> Result<String, ApprovalError> {
    for (name, value) in [
        ("run_id", &request.run_id),
        ("task_id", &request.task_id),
        ("tool", &request.tool),
        ("empty_args_digest", &request.empty_args_digest),
        ("expires_at", &request.expires_at),
    ] {
        if value.trim().is_empty() {
            return Err(ApprovalError::IncompleteRequest(name));
        }
    }
    std::fs::create_dir_all(inbox)?;
    let body = Parked {
        run_id: &request.run_id,
        task_id: &request.task_id,
        tool: &request.tool,
        empty_args_digest: &request.empty_args_digest,
        risk: risk_label(request.risk),
        answerable_by: request.answerable_by,
        window_hours: request.window_hours,
        expires_at: &request.expires_at,
    };
    let target = inbox.join(format!("{}.json", request.run_id));
    let bytes = serde_json::to_vec_pretty(&body).map_err(std::io::Error::other)?;
    std::fs::write(target, &bytes)?;
    Ok(sha256_hex(&bytes))
}

// C-01: list and resolution of issues

pub const RESOLVED_EVENT: &str = "approval.resolved";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
}

impl Decision {
    pub fn label(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::Deny => "deny",
        }
    }

    fn outcome(self) -> (TaskStatus, ApprovalState) {
        match self {
            Decision::Allow => (TaskStatus::HumanValidated, ApprovalState::Allowed),
            Decision::Deny => (TaskStatus::Failed, ApprovalState::Denied),
        }
    }
}

/// Status of the issue. `Other` — explicit fact «resolved by unknown marker» or
/// «task is already not waiting»; it does not merge with `Pending` (Law 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalState {
    Pending,
    Allowed,
    Denied,
    TimedOut,
    Other(String),
}

impl ApprovalState {
    pub fn label(&self) -> &str {
        match self {
            ApprovalState::Pending => "pending",
            ApprovalState::Allowed => "allowed",
            ApprovalState::Denied => "denied",
            ApprovalState::TimedOut => "timed_out",
            ApprovalState::Other(_) => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalEntry {
    pub run_id: String,
    pub task_id: String,
    pub request_hash: String,
    pub expires_at: String,
    pub state: ApprovalState,
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("approval: {0}")]
    Approval(#[from] ApprovalError),
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("no question with hash `{0}`")]
    NotFound(String),
    #[error("the question is unreadable: {0}")]
    InvalidRequest(String),
    #[error("already decided otherwise (decision `{decided}`)")]
    AlreadyResolved {
        request_hash: String,
        decided: String,
    },
    #[error("the answer deadline has not been reached: {expires_at}")]
    NotExpired { expires_at: String },
    #[error("the task is not waiting for a human (status: {0:?})")]
    NotAwaiting(Option<TaskStatus>),
}

#[derive(Deserialize)]
struct ParkedRow {
    run_id: String,
    task_id: String,
    expires_at: String,
}

fn state_from_event(event: &Event) -> ApprovalState {
    match event.payload.get("decision").map(String::as_str) {
        Some("allow") => ApprovalState::Allowed,
        Some("deny") => ApprovalState::Denied,
        Some("timeout") => ApprovalState::TimedOut,
        Some(other) => ApprovalState::Other(other.to_owned()),
        None => ApprovalState::Other("no decision field".to_owned()),
    }
}

fn entry(row: ParkedRow, request_hash: String, state: ApprovalState) -> ApprovalEntry {
    ApprovalEntry {
        run_id: row.run_id,
        task_id: row.task_id,
        request_hash,
        expires_at: row.expires_at,
        state,
    }
}

fn read_rows(inbox: &Path) -> Result<Vec<(ParkedRow, String)>, ResolveError> {
    let dir = match std::fs::read_dir(inbox) {
        Ok(dir) => dir,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(ApprovalError::Io(err).into()),
    };
    let mut rows = Vec::new();
    for item in dir {
        let path = item.map_err(ApprovalError::Io)?.path();
        if path.extension().and_then(std::ffi::OsStr::to_str) != Some("json") {
            continue;
        }
        let bytes = std::fs::read(&path).map_err(ApprovalError::Io)?;
        let row = serde_json::from_slice(&bytes)
            .map_err(|err| ResolveError::InvalidRequest(format!("{}: {err}", path.display())))?;
        rows.push((row, sha256_hex(&bytes)));
    }
    Ok(rows)
}

async fn resolution_event<S: EventStore>(
    store: &S,
    task_id: &str,
    run_id: &str,
) -> Result<Option<Event>, StoreError> {
    let id = format!("approval-resolved:{run_id}");
    Ok(store
        .list_by_task(task_id)
        .await?
        .into_iter()
        .find(|event| event.id == id))
}

fn resolution_event_for(row: &ParkedRow, hash: &str, decision: Decision) -> Event {
    Event {
        id: format!("approval-resolved:{}", row.run_id),
        source: EventSource::Manual,
        event_type: RESOLVED_EVENT.to_owned(),
        actor: "human".to_owned(),
        workspace: None,
        risk: EventRisk::NotApplicable,
        payload: BTreeMap::from([
            ("task_id".into(), row.task_id.clone()),
            ("run_id".into(), row.run_id.clone()),
            ("request_hash".into(), hash.into()),
            ("decision".into(), decision.label().into()),
        ]),
        ts: crate::events::now_rfc3339(),
    }
}

pub async fn list_requests<S: EventStore + TaskStore>(
    store: &S,
    inbox: &Path,
) -> Result<Vec<ApprovalEntry>, ResolveError> {
    let mut entries = Vec::new();
    // One time stamp for the entire call: `list` should not get different responses
    // for the same `now_rfc3339()`.
    let now = crate::events::now_rfc3339();
    for (row, request_hash) in read_rows(inbox)? {
        let state = match resolution_event(store, &row.task_id, &row.run_id).await? {
            Some(event) => state_from_event(&event),
            None => match store.status_of(&row.task_id).await? {
                Some(TaskStatus::AwaitingHumanValidation) => {
                    if deadline_reached(&row.expires_at, &now) {
                        ApprovalState::TimedOut
                    } else {
                        ApprovalState::Pending
                    }
                }
                current => ApprovalState::Other(format!("status {current:?}")),
            },
        };
        entries.push(entry(row, request_hash, state));
    }
    entries.sort_by(|a, b| a.run_id.cmp(&b.run_id));
    Ok(entries)
}

pub async fn resolve<S: EventStore + TaskStore>(
    store: &S,
    inbox: &Path,
    hash: &str,
    decision: Decision,
) -> Result<ApprovalEntry, ResolveError> {
    let (row, request_hash) = read_rows(inbox)?
        .into_iter()
        .find(|(_, row_hash)| row_hash == hash)
        .ok_or_else(|| ResolveError::NotFound(hash.to_owned()))?;
    if let Some(existing) = resolution_event(store, &row.task_id, &row.run_id).await? {
        let state = state_from_event(&existing);
        if state == decision.outcome().1 {
            return Ok(entry(row, request_hash, state));
        }
        return Err(ResolveError::AlreadyResolved {
            request_hash,
            decided: state.label().to_owned(),
        });
    }
    let (target, state) = decision.outcome();
    if !store
        .compare_and_set_status(&row.task_id, TaskStatus::AwaitingHumanValidation, target)
        .await?
    {
        return Err(ResolveError::NotAwaiting(
            store.status_of(&row.task_id).await?,
        ));
    }
    store
        .append(resolution_event_for(&row, &request_hash, decision))
        .await?;
    Ok(entry(row, request_hash, state))
}

fn timeout_event(row: &ParkedRow, request_hash: &str) -> Event {
    Event {
        id: format!("approval-resolved:{}", row.run_id),
        source: EventSource::Manual,
        event_type: RESOLVED_EVENT.to_owned(),
        actor: "human".to_owned(),
        workspace: None,
        risk: EventRisk::NotApplicable,
        payload: BTreeMap::from([
            ("task_id".into(), row.task_id.clone()),
            ("run_id".into(), row.run_id.clone()),
            ("request_hash".into(), request_hash.into()),
            ("decision".into(), "timeout".into()),
            ("reason".into(), "approval_timeout".into()),
        ]),
        ts: crate::events::now_rfc3339(),
    }
}

/// Belongs only to this format `YYYY-MM-DDTHH:MM:SSZ` (UTC): otherwise
/// "expired" would be read from an arbitrary line.
fn is_own_rfc3339_utc(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return false;
    }
    [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
        .iter()
        .all(|&i| bytes[i].is_ascii_digit())
}

/// The deadline has passed if both marks — own format and `expires_at <= now`
/// (lexicographical comparison, correct only for one format).
fn deadline_reached(expires_at: &str, now: &str) -> bool {
    is_own_rfc3339_utc(expires_at) && is_own_rfc3339_utc(now) && expires_at <= now
}

/// Terminal refusal due to an expired question: task falls, question
/// "is solved" automatically. This is not a human solution: `Decision` does not know
/// pro `timeout`, therefore CLI/HTTP will not accept it.
pub async fn expire<S: EventStore + TaskStore>(
    store: &S,
    inbox: &Path,
    hash: &str,
) -> Result<ApprovalEntry, ResolveError> {
    let (row, request_hash) = read_rows(inbox)?
        .into_iter()
        .find(|(_, row_hash)| row_hash == hash)
        .ok_or_else(|| ResolveError::NotFound(hash.to_owned()))?;
    if let Some(existing) = resolution_event(store, &row.task_id, &row.run_id).await? {
        let state = state_from_event(&existing);
        if state == ApprovalState::TimedOut {
            return Ok(entry(row, request_hash, state));
        }
        return Err(ResolveError::AlreadyResolved {
            request_hash,
            decided: state.label().to_owned(),
        });
    }
    let now = crate::events::now_rfc3339();
    if !deadline_reached(&row.expires_at, &now) {
        return Err(ResolveError::NotExpired {
            expires_at: row.expires_at.clone(),
        });
    }
    if !store
        .compare_and_set_status(
            &row.task_id,
            TaskStatus::AwaitingHumanValidation,
            TaskStatus::Failed,
        )
        .await?
    {
        return Err(ResolveError::NotAwaiting(
            store.status_of(&row.task_id).await?,
        ));
    }
    store.append(timeout_event(&row, &request_hash)).await?;
    Ok(entry(row, request_hash, ApprovalState::TimedOut))
}
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

fn unix_secs() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    i64::try_from(secs).unwrap_or(i64::MAX)
}

/// RFC 3339 UTC as `YYYY-MM-DDTHH:MM:SSZ`. Custom formatter, not dependency: `cargo add`
/// Packet is prohibited, but there is already such one in the project (`session.rs`).
fn rfc3339_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil_from_days, algorithm Hanan: inverse of days_from_civil without division on vectors.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{year:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}
