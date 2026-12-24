//! Runtime `Ask` approvals backed by seccomp user notifications.
//!
//! The sandbox helper installs an open/openat/openat2 user-notify filter, passes
//! the listener fd to the guard over `SCM_RIGHTS`, and then execs the tool. The
//! supervisor answers non-secret opens itself and parks a normal approval request
//! for secret opens. The existing HTTP and CLI approval paths resolve that request,
//! so the suspended command resumes only after a human decision.

use std::fs::File;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use stellwerk_core::contract::{DataClass, RiskClass, TaskLimits, TaskSpec, TaskStatus};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{SqliteStore, TaskStore};
use thiserror::Error;

use crate::approval::{self, ApprovalState};
use crate::sys::{self, Notif, NotifResp};

pub const RULE_SECRET_READ: &str = "guard.secret_read";
pub const APPROVAL_TIMEOUT_ENV: &str = "STELLWERK_GUARD_APPROVAL_TIMEOUT_MS";
const DEFAULT_APPROVAL_TIMEOUT: Duration = Duration::from_secs(60);
static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum AskError {
    #[error("seccomp ask: {0}")]
    Io(#[from] io::Error),
    #[error("approval: {0}")]
    Approval(#[from] approval::ApprovalError),
    #[error("approval store: {0}")]
    Store(#[from] stellwerk_store::StoreError),
    #[error("approval listing: {0}")]
    Resolve(#[from] approval::ResolveError),
    #[error("seccomp ask: {0}")]
    Message(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Denial {
    pub rule_id: String,
    pub message: String,
    pub timed_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Supervision {
    pub denials: Vec<Denial>,
}

impl Supervision {
    fn empty() -> Self {
        Self {
            denials: Vec::new(),
        }
    }
}

/// Prepared listener + parked request for one guarded command. `request_hash` is
/// the handle the user passes to `stellwerk approve allow|deny`.
pub struct GuardApproval {
    pub listener: UnixListener,
    pub run_id: String,
    pub task_id: String,
    pub request_hash: String,
    pub store: Arc<SqliteStore>,
    pub inbox: PathBuf,
    pub timeout: Duration,
}

fn unique_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let n = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("guard-{}-{nanos}-{n}", std::process::id())
}

fn approval_timeout() -> Result<Duration, AskError> {
    match std::env::var(APPROVAL_TIMEOUT_ENV) {
        Ok(value) => {
            let ms: u64 = value.parse().map_err(|_| {
                AskError::Message(format!(
                    "{APPROVAL_TIMEOUT_ENV} is not a millisecond count: `{value}`"
                ))
            })?;
            if ms == 0 {
                return Err(AskError::Message(format!(
                    "{APPROVAL_TIMEOUT_ENV} must be greater than zero"
                )));
            }
            Ok(Duration::from_millis(ms))
        }
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_APPROVAL_TIMEOUT),
        Err(std::env::VarError::NotUnicode(_)) => Err(AskError::Message(format!(
            "{APPROVAL_TIMEOUT_ENV} is not valid UTF-8"
        ))),
    }
}

fn db_path() -> PathBuf {
    match std::env::var("STELLWERK_DB") {
        Ok(path) => PathBuf::from(path),
        Err(_) => std::env::temp_dir().join("stellwerk-task.db"),
    }
}

fn inbox_path() -> Result<PathBuf, AskError> {
    let configured = std::env::var(approval::INBOX_ENV).ok();
    Ok(approval::inbox_dir(configured.as_deref())?)
}

fn synthetic_spec(task_id: &str) -> TaskSpec {
    TaskSpec {
        id: task_id.to_owned(),
        goal: "guard runtime approval".to_owned(),
        workspace_ref: "guard".to_owned(),
        model_ref: "guard".to_owned(),
        packet: "guard".to_owned(),
        limits: TaskLimits {
            max_files: 0,
            max_diff_lines: 0,
            timeout_seconds: 10,
            max_retries: 0,
            context_budget_tokens: 0,
            data_class: DataClass::Internal,
        },
        evidence_policy: "guard".to_owned(),
    }
}

/// Binds the seccomp notification socket and parks an approval request. The
/// synthetic task is only the carrier for the existing approval protocol; it is
/// marked `AwaitingHumanValidation` before the command can reach a secret open.
pub fn prepare(socket_path: &Path) -> Result<GuardApproval, AskError> {
    let timeout = approval_timeout()?;
    let store = Arc::new(SqliteStore::open(&db_path()).map_err(AskError::Store)?);
    let run_id = unique_id();
    let task_id = format!("{run_id}-task");
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|e| AskError::Message(format!("approval runtime: {e}")))?;
    rt.block_on(async {
        store.create(synthetic_spec(&task_id)).await?;
        store
            .update_status(&task_id, TaskStatus::AwaitingHumanValidation)
            .await?;
        Ok::<(), AskError>(())
    })?;
    let inbox = inbox_path()?;
    let request = approval::request(
        &run_id,
        &task_id,
        "guard-secret-read",
        ToolRisk::Classified(RiskClass::R3),
    );
    let request_hash = approval::park(&request, &inbox)?;
    let listener = UnixListener::bind(socket_path)?;
    listener.set_nonblocking(true)?;
    Ok(GuardApproval {
        listener,
        run_id,
        task_id,
        request_hash,
        store,
        inbox,
        timeout,
    })
}

/// Handle to the running seccomp supervisor. The caller still owns and waits
/// for the sandbox child; once it exits, set `stop` and join the thread.
pub struct SupervisorHandle {
    pub stop: Arc<AtomicBool>,
    join: std::thread::JoinHandle<Result<Supervision, AskError>>,
}

impl SupervisorHandle {
    pub fn join(self) -> Result<Result<Supervision, AskError>, Box<dyn std::any::Any + Send>> {
        self.join.join()
    }
}

/// Accepts the helper connection, receives the listener fd and starts the
/// supervisor thread.
pub fn start_supervisor(
    approval: GuardApproval,
    stream: UnixStream,
) -> Result<SupervisorHandle, AskError> {
    stream.set_nonblocking(false)?;
    let listener_fd = sys::recv_fd(stream.as_raw_fd())?;
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let GuardApproval {
        listener: _listener,
        run_id: _run_id,
        task_id,
        request_hash,
        store,
        inbox,
        timeout,
    } = approval;
    let ctx = SupervisorContext {
        listener: listener_fd,
        store,
        inbox,
        task_id,
        request_hash,
        timeout,
        stop: thread_stop,
    };
    let join = std::thread::spawn(move || supervise(ctx));
    Ok(SupervisorHandle { stop, join })
}

fn read_process_path(pid: u32, address: u64) -> io::Result<String> {
    let file = File::open(format!("/proc/{pid}/mem"))?;
    let mut out = Vec::new();
    let mut offset = address;
    let mut buf = [0u8; 128];
    while out.len() < 4096 {
        let n = match file.read_at(&mut buf, offset) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if let Some(end) = buf[..n].iter().position(|b| *b == 0) {
            out.extend_from_slice(&buf[..end]);
            break;
        }
        out.extend_from_slice(&buf[..n]);
        offset = offset.saturating_add(n as u64);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn path_argument(notif: &Notif) -> io::Result<String> {
    let nr = notif.data.nr;
    #[cfg(target_arch = "x86_64")]
    let address = if nr == 2 {
        notif.data.args[0]
    } else {
        notif.data.args[1]
    };
    #[cfg(target_arch = "aarch64")]
    let address = notif.data.args[1];
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    let address = notif.data.args[1];
    read_process_path(notif.pid, address)
}

fn is_secret_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let base = Path::new(&lower)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    base == ".env"
        || base.starts_with(".env.")
        || lower.contains("/.env.")
        || base.ends_with(".pem")
        || base == "id_rsa"
        || base.starts_with("id_rsa.")
        || lower.contains("/.ssh/")
        || lower.starts_with("~/.ssh")
        || lower.contains("/.aws/")
        || lower.starts_with("~/.aws")
}

fn deny(rule: &str, message: impl Into<String>, timed_out: bool) -> Denial {
    Denial {
        rule_id: rule.to_owned(),
        message: message.into(),
        timed_out,
    }
}

struct SupervisorContext {
    listener: OwnedFd,
    store: Arc<SqliteStore>,
    inbox: PathBuf,
    task_id: String,
    request_hash: String,
    timeout: Duration,
    stop: Arc<AtomicBool>,
}

fn supervise(ctx: SupervisorContext) -> Result<Supervision, AskError> {
    let SupervisorContext {
        listener,
        store,
        inbox,
        task_id,
        request_hash,
        timeout,
        stop,
    } = ctx;
    let raw = listener.as_raw_fd();
    let deadline = Instant::now() + timeout;
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|e| AskError::Message(format!("supervisor runtime: {e}")))?;
    let mut allowed = false;

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        if !sys::poll_readable(raw, 50)? {
            continue;
        }
        let Some(notif) = sys::recv_notif(raw)? else {
            break;
        };
        let path = match path_argument(&notif) {
            Ok(path) => path,
            Err(err) => {
                let message = format!("cannot inspect open path in pid {}: {err}", notif.pid);
                eprintln!("denied: {message} [{RULE_SECRET_READ}]");
                let _ = sys::send_notif(raw, &NotifResp::deny_errno(notif.id, EACCES));
                let d = deny(RULE_SECRET_READ, message, false);
                return Ok(Supervision { denials: vec![d] });
            }
        };
        if !is_secret_path(&path) {
            let _ = sys::send_notif(raw, &NotifResp::continue_syscall(notif.id));
            continue;
        }
        if allowed {
            let _ = sys::send_notif(raw, &NotifResp::continue_syscall(notif.id));
            continue;
        }
        println!(
            "suspended: approval required hash={request_hash} rule={RULE_SECRET_READ} path={path}"
        );
        let _ = io::stdout().flush();

        loop {
            if stop.load(Ordering::Acquire) {
                let _ = sys::send_notif(raw, &NotifResp::deny_errno(notif.id, EACCES));
                return Ok(Supervision::empty());
            }
            if !sys::notif_id_valid(raw, notif.id) {
                let _ = sys::send_notif(raw, &NotifResp::deny_errno(notif.id, EACCES));
                let d = deny(
                    RULE_SECRET_READ,
                    format!("target exited before approval for `{path}`"),
                    false,
                );
                return Ok(Supervision { denials: vec![d] });
            }
            let entries = rt.block_on(approval::list_requests(store.as_ref(), &inbox))?;
            let state = entries
                .iter()
                .find(|entry| entry.request_hash == request_hash)
                .map(|entry| entry.state.clone());
            match state {
                Some(ApprovalState::Allowed) => {
                    let _ = sys::send_notif(raw, &NotifResp::continue_syscall(notif.id));
                    println!("confirmed: approval allowed for `{path}` [{RULE_SECRET_READ}]");
                    let _ = io::stdout().flush();
                    allowed = true;
                    break;
                }
                Some(ApprovalState::Denied) | Some(ApprovalState::TimedOut) => {
                    let _ = sys::send_notif(raw, &NotifResp::deny_errno(notif.id, EACCES));
                    let message = format!("approval denied for `{path}`");
                    println!("denied: {message} [{RULE_SECRET_READ}]");
                    let _ = io::stdout().flush();
                    let d = deny(RULE_SECRET_READ, message, false);
                    return Ok(Supervision { denials: vec![d] });
                }
                Some(ApprovalState::Other(reason)) => {
                    let message = format!("approval is not pending: {reason}");
                    let _ = sys::send_notif(raw, &NotifResp::deny_errno(notif.id, EACCES));
                    println!("denied: {message} [{RULE_SECRET_READ}]");
                    let d = deny(RULE_SECRET_READ, message, false);
                    return Ok(Supervision { denials: vec![d] });
                }
                Some(ApprovalState::Pending) | None => {}
            }
            if Instant::now() >= deadline {
                let _ = sys::send_notif(raw, &NotifResp::deny_errno(notif.id, EACCES));
                let message = format!("approval timed out for `{path}`");
                println!("denied: {message} [{RULE_SECRET_READ}]");
                let _ = io::stdout().flush();
                let d = deny(RULE_SECRET_READ, message, true);
                // Timeout is a terminal refusal, not an allow.
                rt.block_on(async {
                    let _ = store
                        .compare_and_set_status(
                            &task_id,
                            TaskStatus::AwaitingHumanValidation,
                            TaskStatus::Failed,
                        )
                        .await;
                });
                return Ok(Supervision { denials: vec![d] });
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    Ok(Supervision::empty())
}

const EACCES: i32 = 13;
