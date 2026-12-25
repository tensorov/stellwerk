pub mod http;
pub mod storage;

use std::future::Future;
use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use stellwerk_core::contract::{Event, PolicyLevel, RiskClass, TaskStatus};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{EventStore, ModuleRecord, ModuleStore, SqliteStore, StoreError, TaskStore};
use stellwerk_task::approval::{self, ApprovalEntry, ApprovalState, Decision, ResolveError};
use stellwerk_task::fleet::{EnrolledMember, EnrollmentError, FleetStore, SignedEnrollment};
use stellwerk_task::queue::{FleetQueue, QueueError, QueueJob, QueueState};
use stellwerk_task::receipt::{self, VerifyReport};
use stellwerk_task::runner::{PolicyManifest, PolicyOutcome};
use stellwerk_task::taskfile::TaskFile;

use self::http::{Request, Response};
use self::storage::{FleetApproval, Reservation};

const JSON_LIMIT: usize = 1024 * 1024;

#[derive(Clone)]
pub struct ApproverConfig {
    pub id: String,
    pub token: Vec<u8>,
}

#[derive(Clone)]
pub struct ApiConfig {
    pub bind: String,
    pub db_path: PathBuf,
    pub registry_dir: PathBuf,
    pub inbox_dir: PathBuf,
    pub control_dir: PathBuf,
    pub token: Vec<u8>,
    pub approver: Option<ApproverConfig>,
}

impl ApiConfig {
    pub fn new(
        bind: impl Into<String>,
        db_path: PathBuf,
        registry_dir: PathBuf,
        inbox_dir: PathBuf,
        control_dir: PathBuf,
        token: Vec<u8>,
    ) -> Self {
        Self {
            bind: bind.into(),
            db_path,
            registry_dir,
            inbox_dir,
            control_dir,
            token,
            approver: None,
        }
    }
}

pub trait RunLauncher: Send + Sync {
    fn launch(&self, task_file: &Path) -> Result<String, String>;
}

pub struct DetachedRunLauncher {
    registry_dir: PathBuf,
}

impl DetachedRunLauncher {
    pub fn new(registry_dir: PathBuf) -> Self {
        Self { registry_dir }
    }
}

impl RunLauncher for DetachedRunLauncher {
    fn launch(&self, task_file: &Path) -> Result<String, String> {
        crate::spawn_detached_run_in_registry(
            task_file,
            &self.registry_dir,
            &crate::RunBackendOptions::default(),
        )
        .map(|detached| detached.run_id)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Principal {
    Operator,
    Approver,
}

impl Principal {
    fn role(self) -> &'static str {
        match self {
            Principal::Operator => "operator",
            Principal::Approver => "approver",
        }
    }
}

struct Api {
    config: ApiConfig,
    store: Arc<SqliteStore>,
    fleet: FleetStore,
    queue: FleetQueue,
    registry: Mutex<crate::run_registry::RunRegistry>,
    runtime: tokio::runtime::Runtime,
    launcher: Arc<dyn RunLauncher>,
    shutdown: Arc<AtomicBool>,
}

impl Api {
    fn block_on<F: Future>(&self, future: F) -> F::Output {
        self.runtime.handle().block_on(future)
    }
}

pub struct ApiServer {
    endpoint: SocketAddr,
    shutdown: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ApiServer {
    pub fn start(config: ApiConfig) -> Result<Self, String> {
        let launcher = Arc::new(DetachedRunLauncher::new(config.registry_dir.clone()));
        Self::start_with_launcher(config, launcher)
    }

    pub fn start_with_launcher(
        config: ApiConfig,
        launcher: Arc<dyn RunLauncher>,
    ) -> Result<Self, String> {
        if config.token.is_empty() {
            return Err("API bearer token must not be empty".to_owned());
        }
        if config.bind.trim().is_empty() {
            return Err("API bind address must not be empty".to_owned());
        }
        if let Some(parent) = config
            .db_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("create API database directory: {error}"))?;
        }
        std::fs::create_dir_all(&config.control_dir)
            .map_err(|error| format!("create API control directory: {error}"))?;
        std::fs::create_dir_all(config.control_dir.join("tasks"))
            .map_err(|error| format!("create API task directory: {error}"))?;
        std::fs::create_dir_all(config.control_dir.join("exports"))
            .map_err(|error| format!("create API export directory: {error}"))?;
        storage::init(&config.db_path)?;
        let store = Arc::new(SqliteStore::open(&config.db_path).map_err(|e| e.to_string())?);
        let fleet = FleetStore::open(&config.db_path).map_err(|e| e.to_string())?;
        let queue = FleetQueue::open(&config.db_path).map_err(|e| e.to_string())?;
        let registry = crate::run_registry::RunRegistry::open(&config.registry_dir)
            .map_err(|e| e.to_string())?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .map_err(|error| format!("start API runtime: {error}"))?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let api = Arc::new(Api {
            config,
            store,
            fleet,
            queue,
            registry: Mutex::new(registry),
            runtime,
            launcher,
            shutdown: Arc::clone(&shutdown),
        });
        let listener = TcpListener::bind(&api.config.bind)
            .map_err(|error| format!("bind API listener: {error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("configure API listener: {error}"))?;
        let endpoint = listener
            .local_addr()
            .map_err(|error| format!("read API listener address: {error}"))?;
        let accept_shutdown = Arc::clone(&shutdown);
        let thread = thread::Builder::new()
            .name("stellwerk-api".to_owned())
            .spawn(move || accept_loop(listener, api, accept_shutdown))
            .map_err(|error| format!("spawn API accept thread: {error}"))?;
        Ok(Self {
            endpoint,
            shutdown,
            thread: Some(thread),
        })
    }

    pub fn endpoint(&self) -> SocketAddr {
        self.endpoint
    }

    pub fn wait(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for ApiServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Ok(stream) = TcpStream::connect(self.endpoint) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn accept_loop(listener: TcpListener, api: Arc<Api>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _peer)) => {
                let api = Arc::clone(&api);
                let _ = thread::Builder::new()
                    .name("stellwerk-api-connection".to_owned())
                    .spawn(move || handle_connection(stream, &api));
            }
            Err(_) => thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn handle_connection(stream: TcpStream, api: &Api) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let request = match http::read_request(&mut reader) {
        Ok(Some(request)) => request,
        Ok(None) => return,
        Err(error) => {
            let response = problem_response(error.status, error.code, &error.detail, "");
            let _ = response.write_to(&mut writer);
            return;
        }
    };
    let action = match authorize(api, &request) {
        Ok(principal) => dispatch(api, &request, principal),
        Err(error) => Err(error),
    };
    let result = match action {
        Ok(Action::Response(response)) => response.write_to(&mut writer),
        Ok(Action::EventStream { task_id, after_seq }) => {
            stream_events(api, &mut writer, &task_id, after_seq)
        }
        Ok(Action::LogStream { run_id, after }) => stream_logs(api, &mut writer, &run_id, after),
        Err(error) => {
            let response = problem_response(error.status, error.code, &error.detail, &request.path);
            response.write_to(&mut writer)
        }
    };
    let _ = result;
}

enum Action {
    Response(Response),
    EventStream { task_id: String, after_seq: u64 },
    LogStream { run_id: String, after: u64 },
}

#[derive(Debug)]
struct ApiError {
    status: u16,
    code: &'static str,
    detail: String,
}

impl ApiError {
    fn new(status: u16, code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            status,
            code,
            detail: detail.into(),
        }
    }

    fn internal() -> Self {
        Self::new(
            500,
            "internal_error",
            "the server could not complete the request",
        )
    }

    fn not_found(what: &str) -> Self {
        Self::new(404, "not_found", format!("{what} was not found"))
    }

    fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(400, "bad_request", detail)
    }

    fn conflict(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(409, code, detail)
    }

    fn validation(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(422, code, detail)
    }

    fn forbidden(code: &'static str, detail: impl Into<String>) -> Self {
        Self::new(403, code, detail)
    }
}

fn problem_response(status: u16, code: &str, detail: &str, instance: &str) -> Response {
    let body = json!({
        "type": "about:blank",
        "title": http::reason(status),
        "status": status,
        "code": code,
        "detail": detail,
        "instance": instance,
    });
    let mut response = Response::json(status, &body);
    response.set_header("content-type", "application/problem+json; charset=utf-8");
    if status == 401 {
        response.set_header("www-authenticate", "Bearer");
    }
    response
}

fn authorize(api: &Api, request: &Request) -> Result<Principal, ApiError> {
    let segments = segments(&request.path);
    if request.method == "GET"
        && matches!(segments.as_slice(), ["v1", "healthz"] | ["v1", "readyz"])
    {
        return Ok(Principal::Operator);
    }
    let Some(header) = request.header("authorization") else {
        return Err(ApiError::new(
            401,
            "unauthorized",
            "a bearer token is required",
        ));
    };
    let mut scheme_and_token = header.splitn(2, [' ', '\t']);
    let scheme = scheme_and_token.next().unwrap_or("");
    let token = scheme_and_token
        .next()
        .unwrap_or("")
        .trim_start_matches([' ', '\t']);
    if !scheme.eq_ignore_ascii_case("bearer") {
        return Err(ApiError::new(
            401,
            "unauthorized",
            "the Authorization header must use the Bearer scheme",
        ));
    }
    if token.is_empty() {
        return Err(ApiError::new(
            401,
            "unauthorized",
            "the bearer token is missing",
        ));
    }
    if token.bytes().any(|b| b.is_ascii_control() || b == b' ') {
        return Err(ApiError::new(
            401,
            "unauthorized",
            "the bearer token is invalid",
        ));
    }
    if constant_time_eq(token.as_bytes(), &api.config.token) {
        return Ok(Principal::Operator);
    }
    if let Some(approver) = &api.config.approver {
        if constant_time_eq(token.as_bytes(), &approver.token) {
            return Ok(Principal::Approver);
        }
    }
    Err(ApiError::new(
        401,
        "unauthorized",
        "the bearer token is invalid",
    ))
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    let length = left.len().max(right.len());
    for index in 0..length {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(a ^ b);
    }
    difference == 0
}

fn dispatch(api: &Api, request: &Request, principal: Principal) -> Result<Action, ApiError> {
    let path = request.path.as_str();
    let segments = segments(path);
    if principal == Principal::Approver {
        let allowed = matches!(
            (request.method.as_str(), segments.as_slice()),
            ("GET", ["v1", "whoami"])
                | ("GET", ["v1", "approvals", _])
                | ("GET", ["v1", "workspaces", _, "approvals"])
                | ("POST", ["v1", "approvals", _, "decision"])
        );
        if !allowed {
            return Err(ApiError::forbidden(
                "forbidden",
                "the approver token is limited to approval decisions",
            ));
        }
    }
    if requires_idempotency(&request.method, &segments) {
        return execute_idempotent(api, request, principal);
    }
    execute(api, request, principal)
}

fn safe_post(segments: &[&str]) -> bool {
    matches!(
        segments,
        ["v1", "policies", "evaluate"]
            | ["v1", "policies", "explain"]
            | ["v1", "receipts", "verify"]
    )
}

fn requires_idempotency(method: &str, segments: &[&str]) -> bool {
    matches!(method, "POST" | "PUT" | "PATCH" | "DELETE")
        && !(method == "POST" && safe_post(segments))
}

fn execute_idempotent(
    api: &Api,
    request: &Request,
    principal: Principal,
) -> Result<Action, ApiError> {
    let key = request.header("idempotency-key").ok_or_else(|| {
        ApiError::new(
            400,
            "idempotency_key_required",
            "an Idempotency-Key header is required for mutating requests",
        )
    })?;
    if key.is_empty() || key.len() > 200 || key.bytes().any(|b| !(0x21..=0x7e).contains(&b)) {
        return Err(ApiError::validation(
            "invalid_idempotency_key",
            "Idempotency-Key must be 1..=200 visible ASCII characters",
        ));
    }
    let fingerprint = fingerprint(&request.method, &request.target, &request.body, principal);
    let reservation = storage::reserve(&api.config.db_path, key, &fingerprint)
        .map_err(|_| ApiError::internal())?;
    match reservation {
        Reservation::Replay(response) => return Ok(Action::Response(response)),
        Reservation::Conflict => {
            return Err(ApiError::conflict(
                "idempotency_conflict",
                "the Idempotency-Key was already used with a different request",
            ))
        }
        Reservation::InProgress => {
            return Err(ApiError::conflict(
                "idempotency_in_progress",
                "a request with this Idempotency-Key is still in progress",
            ))
        }
        Reservation::New => {}
    }
    let result = execute(api, request, principal);
    let response = match result {
        Ok(Action::Response(response)) => response,
        Ok(Action::EventStream { .. } | Action::LogStream { .. }) => {
            let _ = storage::release(&api.config.db_path, key);
            return Err(ApiError::internal());
        }
        Err(error) => {
            if error.status >= 500 {
                let _ = storage::release(&api.config.db_path, key);
                return Err(error);
            }
            problem_response(error.status, error.code, &error.detail, &request.path)
        }
    };
    if response.status >= 500 {
        let _ = storage::release(&api.config.db_path, key);
        return Ok(Action::Response(response));
    }
    if storage::save_response(&api.config.db_path, key, &response).is_err() {
        let _ = storage::release(&api.config.db_path, key);
        return Err(ApiError::internal());
    }
    Ok(Action::Response(response))
}

fn fingerprint(method: &str, target: &str, body: &[u8], principal: Principal) -> String {
    let mut hasher = Sha256::new();
    hasher.update(method.as_bytes());
    hasher.update(b"\n");
    hasher.update(principal.role().as_bytes());
    hasher.update(b"\n");
    hasher.update(target.as_bytes());
    hasher.update(b"\0");
    hasher.update(body);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn segments(path: &str) -> Vec<&str> {
    path.split('/')
        .filter(|segment| !segment.is_empty())
        .collect()
}

fn execute(api: &Api, request: &Request, principal: Principal) -> Result<Action, ApiError> {
    let method = request.method.as_str();
    let path = segments(&request.path);
    match (method, path.as_slice()) {
        ("GET", ["v1", "healthz"]) => Ok(Action::Response(Response::json(
            200,
            &json!({"status":"ok"}),
        ))),
        ("GET", ["v1", "readyz"]) => ready(api),
        ("GET", ["v1", "meta"]) => Ok(Action::Response(Response::json(
            200,
            &json!({
                "service": "stellwerk",
                "name": "stellwerk",
                "version": env!("CARGO_PKG_VERSION"),
                "api_version": "v1",
                "openapi": "/v1/openapi.json",
                "auth": "bearer",
                "idempotency": "Idempotency-Key required for mutating requests",
            }),
        ))),
        ("GET", ["v1", "whoami"]) => Ok(Action::Response(Response::json(
            200,
            &json!({
                "subject": match principal { Principal::Operator => "operator", Principal::Approver => "approver" },
                "role": principal.role(),
                "roles": match principal { Principal::Operator => vec!["operator"], Principal::Approver => vec!["approver"] },
            }),
        ))),
        ("GET", ["v1", "tokens"]) => tokens(api),
        ("GET", ["v1", "openapi.json"]) => Ok(Action::Response(Response::json(200, &openapi()))),
        ("GET", ["v1", "workspaces"]) => list_workspaces(api, request),
        ("GET", ["v1", "workspaces", ws]) => get_workspace(api, ws),
        ("GET", ["v1", "workspaces", ws, "tasks"]) => list_tasks(api, request, ws),
        ("GET", ["v1", "workspaces", ws, "tasks", task]) => get_task(api, ws, task),
        ("GET", ["v1", "workspaces", ws, "runs"]) => list_runs(api, request, ws),
        ("POST", ["v1", "workspaces", ws, "runs"]) => create_run(api, request, ws),
        ("GET", ["v1", "runs", run]) => get_run(api, run),
        ("POST", ["v1", "runs", run, "cancel"]) => cancel_run(api, run),
        ("GET", ["v1", "runs", run, "logs"]) => get_run_logs(api, run),
        ("GET", ["v1", "runs", run, "logs", "stream"]) => {
            let after = stream_cursor(request, "offset")?;
            ensure_run_exists(api, run)?;
            Ok(Action::LogStream {
                run_id: run.to_string(),
                after,
            })
        }
        ("GET", ["v1", "fleet", "members"]) => list_members(api, request),
        ("POST", ["v1", "fleet", "members"]) => enroll_member(api, request),
        ("GET", ["v1", "fleet", "members", id]) => get_member(api, id),
        ("GET", ["v1", "fleet", "jobs"]) => list_jobs(api, request),
        ("POST", ["v1", "fleet", "jobs"]) => enqueue_job(api, request),
        ("GET", ["v1", "fleet", "jobs", id]) => get_job(api, id),
        ("POST", ["v1", "fleet", "queue", "claim"]) => claim_job(api, request),
        ("POST", ["v1", "fleet", "jobs", id, "ack"]) => finish_job(api, request, id, true),
        ("POST", ["v1", "fleet", "jobs", id, "nack"]) => finish_job(api, request, id, false),
        ("GET", ["v1", "fleet", "tasks", task, "approval-route"]) => get_approval_route(api, task),
        ("PUT" | "DELETE", ["v1", "fleet", "tasks", task, "approval-route"]) => {
            approval_route(api, request, method, task)
        }
        ("POST", ["v1", "fleet", "approval-requests"]) => create_fleet_approval(api, request),
        ("GET", ["v1", "workspaces", ws, "approvals"]) => list_approvals(api, request, ws),
        ("GET", ["v1", "approvals", id]) => get_approval(api, id),
        ("POST", ["v1", "approvals", id, "decision"]) => {
            if principal != Principal::Approver {
                return Err(ApiError::forbidden(
                    "not_approver",
                    "approval decisions require an approver token",
                ));
            }
            decide_approval(api, request, id)
        }
        ("GET", ["v1", "tasks", task, "events"]) => list_events(api, request, task),
        ("GET", ["v1", "tasks", task, "events", "stream"]) => {
            let after = stream_cursor(request, "after_seq")?;
            ensure_task_exists(api, task)?;
            Ok(Action::EventStream {
                task_id: task.to_string(),
                after_seq: after,
            })
        }
        ("POST", ["v1", "policies", "evaluate"]) => evaluate_policy(api, request, false),
        ("POST", ["v1", "policies", "explain"]) => evaluate_policy(api, request, true),
        ("GET", ["v1", "workspaces", ws, "receipts"]) => list_receipts(api, request, ws),
        ("GET", ["v1", "receipts", task]) => get_receipt(api, task),
        ("GET", ["v1", "receipts", task, "export"]) => export_receipt(api, task),
        ("POST", ["v1", "receipts", "verify"]) => verify_receipt_bundle(api, request),
        ("GET", ["v1", "operations", id]) => get_operation(api, id),
        ("GET", ["v1", "modules"]) => list_modules(api, request),
        ("GET", ["v1", "modules", name]) => get_module(api, name),
        ("PUT", ["v1", "modules", name, "lock-entry"]) => put_module(api, request, name),
        _ => Err(ApiError::not_found("route")),
    }
}

fn ready(api: &Api) -> Result<Action, ApiError> {
    let storage_ok = storage::ping(&api.config.db_path).is_ok();
    let registry_ok = api
        .registry
        .lock()
        .map(|registry| registry.list().is_ok())
        .unwrap_or(false);
    if storage_ok && registry_ok {
        Ok(Action::Response(Response::json(
            200,
            &json!({"status":"ready","checks":{"storage":true,"registry":true}}),
        )))
    } else {
        Ok(Action::Response(Response::json(
            503,
            &json!({"status":"unavailable","checks":{"storage":storage_ok,"registry":registry_ok}}),
        )))
    }
}

fn tokens(api: &Api) -> Result<Action, ApiError> {
    let mut items = vec![json!({"id":"operator","kind":"bearer"})];
    if let Some(approver) = &api.config.approver {
        items.push(json!({"id":approver.id,"kind":"bearer","scope":"approvals"}));
    }
    Ok(Action::Response(Response::json(
        200,
        &json!({"items":items}),
    )))
}

fn openapi() -> Value {
    let mut paths = serde_json::Map::new();
    paths.insert(
        "/v1/healthz".to_owned(),
        json!({"get": {"summary": "Liveness"}}),
    );
    paths.insert(
        "/v1/readyz".to_owned(),
        json!({"get": {"summary": "Readiness"}}),
    );
    paths.insert(
        "/v1/meta".to_owned(),
        json!({"get": {"summary": "Service metadata"}}),
    );
    paths.insert(
        "/v1/whoami".to_owned(),
        json!({"get": {"summary": "Current principal"}}),
    );
    paths.insert(
        "/v1/tokens".to_owned(),
        json!({"get": {"summary": "List configured token identities"}}),
    );
    paths.insert(
        "/v1/openapi.json".to_owned(),
        json!({"get": {"summary": "OpenAPI document"}}),
    );
    paths.insert(
        "/v1/workspaces".to_owned(),
        json!({"get": {"summary": "List workspaces"}}),
    );
    paths.insert(
        "/v1/workspaces/{workspace}".to_owned(),
        json!({"get": {"summary": "Get workspace"}}),
    );
    paths.insert(
        "/v1/workspaces/{workspace}/tasks".to_owned(),
        json!({"get": {"summary": "List workspace tasks"}}),
    );
    paths.insert(
        "/v1/workspaces/{workspace}/tasks/{task}".to_owned(),
        json!({"get": {"summary": "Get task"}}),
    );
    paths.insert(
        "/v1/workspaces/{workspace}/runs".to_owned(),
        json!({"get": {"summary": "List runs"}, "post": {"summary": "Start a run"}}),
    );
    paths.insert(
        "/v1/workspaces/{workspace}/approvals".to_owned(),
        json!({"get": {"summary": "List approvals"}}),
    );
    paths.insert(
        "/v1/workspaces/{workspace}/receipts".to_owned(),
        json!({"get": {"summary": "List receipts"}}),
    );
    paths.insert(
        "/v1/runs/{run}".to_owned(),
        json!({"get": {"summary": "Get run"}}),
    );
    paths.insert(
        "/v1/runs/{run}/cancel".to_owned(),
        json!({"post": {"summary": "Cancel run"}}),
    );
    paths.insert(
        "/v1/runs/{run}/logs".to_owned(),
        json!({"get": {"summary": "Read run log"}}),
    );
    paths.insert(
        "/v1/runs/{run}/logs/stream".to_owned(),
        json!({"get": {"summary": "Stream run log"}}),
    );
    paths.insert(
        "/v1/fleet/members".to_owned(),
        json!({"get": {"summary": "List fleet members"}, "post": {"summary": "Enroll member"}}),
    );
    paths.insert(
        "/v1/fleet/members/{member}".to_owned(),
        json!({"get": {"summary": "Get fleet member"}}),
    );
    paths.insert(
        "/v1/fleet/jobs".to_owned(),
        json!({"get": {"summary": "List queue jobs"}, "post": {"summary": "Enqueue job"}}),
    );
    paths.insert(
        "/v1/fleet/jobs/{job}".to_owned(),
        json!({"get": {"summary": "Get queue job"}}),
    );
    paths.insert(
        "/v1/fleet/jobs/{job}/ack".to_owned(),
        json!({"post": {"summary": "Acknowledge job"}}),
    );
    paths.insert(
        "/v1/fleet/jobs/{job}/nack".to_owned(),
        json!({"post": {"summary": "Negatively acknowledge job"}}),
    );
    paths.insert(
        "/v1/fleet/queue/claim".to_owned(),
        json!({"post": {"summary": "Claim job"}}),
    );
    paths.insert("/v1/fleet/tasks/{task}/approval-route".to_owned(), json!({"get": {"summary": "Get approval route"}, "put": {"summary": "Set approval route"}, "delete": {"summary": "Delete approval route"}}));
    paths.insert(
        "/v1/fleet/approval-requests".to_owned(),
        json!({"post": {"summary": "Create fleet approval request"}}),
    );
    paths.insert(
        "/v1/approvals/{id}".to_owned(),
        json!({"get": {"summary": "Get approval"}}),
    );
    paths.insert(
        "/v1/approvals/{id}/decision".to_owned(),
        json!({"post": {"summary": "Decide approval"}}),
    );
    paths.insert(
        "/v1/tasks/{task}/events".to_owned(),
        json!({"get": {"summary": "List task events"}}),
    );
    paths.insert(
        "/v1/tasks/{task}/events/stream".to_owned(),
        json!({"get": {"summary": "Stream task events"}}),
    );
    paths.insert(
        "/v1/policies/evaluate".to_owned(),
        json!({"post": {"summary": "Evaluate policy"}}),
    );
    paths.insert(
        "/v1/policies/explain".to_owned(),
        json!({"post": {"summary": "Explain policy"}}),
    );
    paths.insert(
        "/v1/receipts/{task}".to_owned(),
        json!({"get": {"summary": "Verify receipts"}}),
    );
    paths.insert(
        "/v1/receipts/{task}/export".to_owned(),
        json!({"get": {"summary": "Export receipt bundle"}}),
    );
    paths.insert(
        "/v1/receipts/verify".to_owned(),
        json!({"post": {"summary": "Verify receipt bundle"}}),
    );
    paths.insert(
        "/v1/operations/{id}".to_owned(),
        json!({"get": {"summary": "Get operation"}}),
    );
    paths.insert(
        "/v1/modules".to_owned(),
        json!({"get": {"summary": "List modules"}}),
    );
    paths.insert(
        "/v1/modules/{module}".to_owned(),
        json!({"get": {"summary": "Get module"}}),
    );
    paths.insert(
        "/v1/modules/{module}/lock-entry".to_owned(),
        json!({"put": {"summary": "Upsert module lock entry"}}),
    );
    json!({
        "openapi": "3.1.0",
        "info": {"title": "Stellwerk API", "version": "v1"},
        "paths": Value::Object(paths),
        "components": {
            "securitySchemes": {"bearerAuth": {"type": "http", "scheme": "bearer"}}
        },
        "security": [{"bearerAuth": []}]
    })
}

fn parse_body<T: DeserializeOwned>(request: &Request) -> Result<T, ApiError> {
    if request.body.len() > JSON_LIMIT {
        return Err(ApiError::new(
            413,
            "payload_too_large",
            "request body is too large",
        ));
    }
    let content_type = request.header("content-type").unwrap_or("");
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if media_type != "application/json" && !media_type.ends_with("+json") {
        return Err(ApiError::new(
            415,
            "unsupported_media_type",
            "request bodies must use application/json",
        ));
    }
    serde_json::from_slice(&request.body).map_err(|_| {
        ApiError::bad_request("request body must be valid JSON matching the API schema")
    })
}

fn limit_cursor(request: &Request) -> Result<(usize, usize), ApiError> {
    let limit = match request.query("limit") {
        None => 50,
        Some(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|value| (1..=200).contains(value))
            .ok_or_else(|| ApiError::bad_request("limit must be an integer from 1 to 200"))?,
    };
    let offset = match request.query("cursor") {
        None => 0,
        Some(raw) => raw
            .parse::<usize>()
            .map_err(|_| ApiError::bad_request("cursor is invalid"))?,
    };
    Ok((limit, offset))
}

fn paginate<T: Serialize>(request: &Request, items: Vec<T>) -> Result<Value, ApiError> {
    let (limit, offset) = limit_cursor(request)?;
    let total = items.len();
    let page: Vec<Value> = items
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|item| serde_json::to_value(item).unwrap_or(Value::Null))
        .collect();
    let next = offset.saturating_add(page.len());
    let next_cursor = if next < total {
        Some(next.to_string())
    } else {
        None
    };
    Ok(json!({"items": page, "next_cursor": next_cursor}))
}

fn stream_cursor(request: &Request, query_name: &str) -> Result<u64, ApiError> {
    if let Some(raw) = request.header("last-event-id") {
        return raw
            .parse::<u64>()
            .map_err(|_| ApiError::bad_request("Last-Event-ID is invalid"));
    }
    match request.query(query_name) {
        None => Ok(0),
        Some(raw) => raw.parse::<u64>().map_err(|_| {
            ApiError::bad_request(format!("{query_name} must be an unsigned integer"))
        }),
    }
}

fn api_json<T: Serialize>(status: u16, value: &T) -> Result<Action, ApiError> {
    Ok(Action::Response(Response::json(status, value)))
}

fn list_workspaces(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let rows = storage::list_workspaces(&api.config.db_path).map_err(|_| ApiError::internal())?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, task_count)| json!({"id": id, "task_count": task_count}))
        .collect();
    let page = paginate(request, items)?;
    Ok(Action::Response(Response::json(200, &page)))
}

fn workspace_exists(api: &Api, workspace: &str) -> Result<bool, ApiError> {
    let rows = storage::list_workspaces(&api.config.db_path).map_err(|_| ApiError::internal())?;
    Ok(rows.iter().any(|(id, _)| id == workspace))
}

fn get_workspace(api: &Api, workspace: &str) -> Result<Action, ApiError> {
    let rows = storage::list_workspaces(&api.config.db_path).map_err(|_| ApiError::internal())?;
    let Some((_, count)) = rows.into_iter().find(|(id, _)| id == workspace) else {
        return Err(ApiError::not_found("workspace"));
    };
    api_json(200, &json!({"id": workspace, "task_count": count}))
}

fn task_view(api: &Api, task: &stellwerk_core::contract::TaskSpec) -> Result<Value, ApiError> {
    let status = api
        .block_on(api.store.status_of(&task.id))
        .map_err(|_| ApiError::internal())?;
    let mut value = serde_json::to_value(task).map_err(|_| ApiError::internal())?;
    if let Some(object) = value.as_object_mut() {
        object.insert(
            "status".to_owned(),
            serde_json::to_value(status.unwrap_or(TaskStatus::Draft))
                .map_err(|_| ApiError::internal())?,
        );
    }
    Ok(value)
}

fn list_tasks(api: &Api, request: &Request, workspace: &str) -> Result<Action, ApiError> {
    if !workspace_exists(api, workspace)? {
        return Err(ApiError::not_found("workspace"));
    }
    let tasks = api
        .block_on(api.store.list_by_workspace(workspace))
        .map_err(|_| ApiError::internal())?;
    let mut items = Vec::with_capacity(tasks.len());
    for task in tasks {
        items.push(task_view(api, &task)?);
    }
    let page = paginate(request, items)?;
    Ok(Action::Response(Response::json(200, &page)))
}

fn get_task(api: &Api, workspace: &str, task: &str) -> Result<Action, ApiError> {
    let task = api
        .block_on(TaskStore::get(&*api.store, task))
        .map_err(|_| ApiError::internal())?
        .ok_or_else(|| ApiError::not_found("task"))?;
    if task.workspace_ref != workspace {
        return Err(ApiError::not_found("task"));
    }
    api_json(200, &task_view(api, &task)?)
}

fn ensure_task_exists(api: &Api, task: &str) -> Result<(), ApiError> {
    let found = api
        .block_on(TaskStore::get(&*api.store, task))
        .map_err(|_| ApiError::internal())?;
    if found.is_none() {
        return Err(ApiError::not_found("task"));
    }
    Ok(())
}

fn public_run(record: &crate::run_registry::RunRecord) -> Value {
    let state = format!("{:?}", record.state);
    json!({
        "run_id": record.run_id.to_string(),
        "task_id": record.task_id,
        "state": state,
        "sandbox": record.sandbox,
        "started_at": record.started_at,
        "cancel_requested_at": record.cancel_requested_at,
        "finished_at": record.finished_at,
        "exit_code": record.exit_code,
        "detail": record.detail,
    })
}

fn registry_err(error: crate::run_registry::RegistryError) -> ApiError {
    match error {
        crate::run_registry::RegistryError::NotFound(_) => ApiError::not_found("run"),
        crate::run_registry::RegistryError::NoLog(_) => ApiError::not_found("run log"),
        crate::run_registry::RegistryError::Invalid(_) => ApiError::not_found("run"),
        _ => ApiError::internal(),
    }
}

fn list_runs(api: &Api, request: &Request, workspace: &str) -> Result<Action, ApiError> {
    if !workspace_exists(api, workspace)? {
        return Err(ApiError::not_found("workspace"));
    }
    let records = {
        let registry = api.registry.lock().map_err(|_| ApiError::internal())?;
        registry.list().map_err(registry_err)?
    };
    let mut items = Vec::new();
    for record in records {
        let Some(task) = api
            .block_on(TaskStore::get(&*api.store, &record.task_id))
            .map_err(|_| ApiError::internal())?
        else {
            continue;
        };
        if task.workspace_ref == workspace {
            items.push(public_run(&record));
        }
    }
    let page = paginate(request, items)?;
    Ok(Action::Response(Response::json(200, &page)))
}

fn create_run(api: &Api, request: &Request, workspace: &str) -> Result<Action, ApiError> {
    let parsed_file: TaskFile = parse_body(request)?;
    if parsed_file.spec.workspace_ref != workspace {
        return Err(ApiError::validation(
            "workspace_mismatch",
            "task.workspace_ref must equal the workspace in the request path",
        ));
    }
    let toml_text = toml::to_string(&parsed_file)
        .map_err(|_| ApiError::validation("invalid_task", "task cannot be serialized"))?;
    let task_file = TaskFile::from_toml_str(&toml_text)
        .map_err(|error| ApiError::validation("invalid_task", format!("invalid task: {error}")))?;
    let spec = task_file
        .clone()
        .into_spec()
        .map_err(|error| ApiError::validation("invalid_task", format!("invalid task: {error}")))?;
    let id = spec.id.clone();
    let stored = api
        .block_on(api.store.create(spec))
        .map_err(|error| match error {
            StoreError::Conflict(_) => ApiError::conflict("already_exists", "task already exists"),
            _ => ApiError::internal(),
        })?;
    if stored.id != id {
        return Err(ApiError::internal());
    }
    let task_path = api
        .config
        .control_dir
        .join("tasks")
        .join(format!("{}.toml", sha256_hex(id.as_bytes())));
    std::fs::write(&task_path, toml_text).map_err(|_| ApiError::internal())?;
    let run_id = match api.launcher.launch(&task_path) {
        Ok(run_id) => run_id,
        Err(_) => {
            let _ = api.block_on(api.store.update_status(&id, TaskStatus::Failed));
            return Err(ApiError::internal());
        }
    };
    let operation_id = format!("op-{run_id}");
    storage::insert_operation(
        &api.config.db_path,
        &operation_id,
        "run.launch",
        "accepted",
        &run_id,
    )
    .map_err(|_| ApiError::internal())?;
    let body = json!({
        "id": operation_id,
        "kind": "run.launch",
        "status": "accepted",
        "subject_id": run_id,
        "run_id": run_id,
        "task_id": id,
    });
    Ok(Action::Response(Response::json(202, &body).with_header(
        "location",
        &format!("/v1/operations/{operation_id}"),
    )))
}

fn ensure_run_exists(api: &Api, run_id: &str) -> Result<(), ApiError> {
    let run_id =
        crate::run_registry::RunId::parse(run_id).map_err(|_| ApiError::not_found("run"))?;
    let registry = api.registry.lock().map_err(|_| ApiError::internal())?;
    let exists = registry.get(&run_id).map_err(registry_err)?.is_some();
    if !exists {
        return Err(ApiError::not_found("run"));
    }
    Ok(())
}

fn get_run(api: &Api, run_id: &str) -> Result<Action, ApiError> {
    let run_id =
        crate::run_registry::RunId::parse(run_id).map_err(|_| ApiError::not_found("run"))?;
    let registry = api.registry.lock().map_err(|_| ApiError::internal())?;
    let record = registry
        .get(&run_id)
        .map_err(registry_err)?
        .ok_or_else(|| ApiError::not_found("run"))?;
    api_json(200, &public_run(&record))
}

fn cancel_run(api: &Api, run_id: &str) -> Result<Action, ApiError> {
    let run_id =
        crate::run_registry::RunId::parse(run_id).map_err(|_| ApiError::not_found("run"))?;
    let outcome = {
        let registry = api.registry.lock().map_err(|_| ApiError::internal())?;
        registry.cancel(&run_id).map_err(registry_err)?
    };
    match outcome {
        crate::run_registry::CancelOutcome::Cancelled
        | crate::run_registry::CancelOutcome::AlreadyTerminal(_) => {
            let registry = api.registry.lock().map_err(|_| ApiError::internal())?;
            let record = registry
                .get(&run_id)
                .map_err(registry_err)?
                .ok_or_else(|| ApiError::not_found("run"))?;
            api_json(200, &public_run(&record))
        }
        crate::run_registry::CancelOutcome::Lost(_) => Err(ApiError::conflict(
            "run_lost",
            "the run process could not be identified safely; it was not signalled",
        )),
    }
}

fn get_run_logs(api: &Api, run_id: &str) -> Result<Action, ApiError> {
    let run_id =
        crate::run_registry::RunId::parse(run_id).map_err(|_| ApiError::not_found("run"))?;
    let registry = api.registry.lock().map_err(|_| ApiError::internal())?;
    let log = registry.read_log(&run_id).map_err(registry_err)?;
    Ok(Action::Response(Response::text(
        200,
        "text/plain; charset=utf-8",
        log,
    )))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn representation_etag<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    format!("\"{}\"", sha256_hex(&bytes))
}

fn approval_route_etag(task: &str, approver_id: &str) -> String {
    format!(
        "\"{}\"",
        sha256_hex(format!("approval-route\n{task}\n{approver_id}").as_bytes())
    )
}

fn precondition_failed(detail: &str) -> ApiError {
    ApiError::new(412, "precondition_failed", detail)
}

fn if_match_satisfied(request: &Request, current: Option<&str>) -> Result<(), ApiError> {
    let Some(header) = request.header("if-match") else {
        return Ok(());
    };
    let header = header.trim();
    if header == "*" {
        return if current.is_some() {
            Ok(())
        } else {
            Err(precondition_failed(
                "If-Match: * requires an existing resource",
            ))
        };
    }
    let Some(current) = current else {
        return Err(precondition_failed(
            "the resource does not have a current ETag",
        ));
    };
    if header
        .split(',')
        .any(|candidate| candidate.trim() == current)
    {
        Ok(())
    } else {
        Err(precondition_failed(
            "If-Match does not match the current ETag",
        ))
    }
}

fn require_if_match_for_existing(request: &Request, current: Option<&str>) -> Result<(), ApiError> {
    if current.is_some() && request.header("if-match").is_none() {
        return Err(ApiError::new(
            428,
            "precondition_required",
            "If-Match is required when updating an existing resource",
        ));
    }
    if_match_satisfied(request, current)
}

fn if_none_match_blocks(request: &Request, current: Option<&str>) -> Result<(), ApiError> {
    let Some(header) = request.header("if-none-match") else {
        return Ok(());
    };
    let header = header.trim();
    if header == "*" {
        if current.is_some() {
            return Err(precondition_failed(
                "If-None-Match: * requires an absent resource",
            ));
        }
        return Ok(());
    }
    let Some(current) = current else {
        return Ok(());
    };
    if header
        .split(',')
        .any(|candidate| candidate.trim() == current)
    {
        return Err(precondition_failed(
            "If-None-Match matches the current ETag",
        ));
    }
    Ok(())
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn member_json(member: &EnrolledMember) -> Value {
    json!({
        "member_id": member.record.member_id,
        "identity": member.record.identity,
        "capabilities": member.record.capabilities,
        "public_key": member.record.public_key,
        "signature": member.signature,
        "expires_at_unix": member.record.expires_at_unix,
    })
}

fn enroll_error(error: EnrollmentError) -> ApiError {
    match error {
        EnrollmentError::Unsigned => {
            ApiError::validation("unsigned", "the enrollment has no signature")
        }
        EnrollmentError::BadSignature => {
            ApiError::validation("bad_signature", "the enrollment signature does not verify")
        }
        EnrollmentError::InvalidKey => {
            ApiError::validation("invalid_key", "the enrollment signing key is invalid")
        }
        EnrollmentError::InvalidPublicKey => {
            ApiError::validation("invalid_public_key", "the enrollment public key is invalid")
        }
        EnrollmentError::Expired { .. } => {
            ApiError::validation("expired", "the enrollment has expired")
        }
        EnrollmentError::InvalidRecord(field) => ApiError::validation(
            "invalid_record",
            format!("enrollment field `{field}` is empty"),
        ),
        EnrollmentError::Store(message) if message.contains("UNIQUE") => {
            ApiError::conflict("already_exists", "member already exists")
        }
        EnrollmentError::Store(_) | EnrollmentError::Serialization(_) => ApiError::internal(),
    }
}

fn enroll_member(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let signed: SignedEnrollment = parse_body(request)?;
    let member = api
        .fleet
        .enroll(&signed, now_unix())
        .map_err(enroll_error)?;
    api_json(201, &member_json(&member))
}

fn list_members(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let members = api.fleet.list().map_err(enroll_error)?;
    let items: Vec<Value> = members.iter().map(member_json).collect();
    let page = paginate(request, items)?;
    Ok(Action::Response(Response::json(200, &page)))
}

fn get_member(api: &Api, id: &str) -> Result<Action, ApiError> {
    let members = api.fleet.list().map_err(enroll_error)?;
    let member = members
        .iter()
        .find(|member| member.record.member_id == id)
        .ok_or_else(|| ApiError::not_found("fleet member"))?;
    api_json(200, &member_json(member))
}

fn queue_error(error: QueueError) -> ApiError {
    match error {
        QueueError::DuplicateJob(_) => ApiError::conflict("already_exists", "job already exists"),
        QueueError::NotFound(_) => ApiError::not_found("job"),
        QueueError::LeaseLost { .. } | QueueError::NotLeased { .. } => {
            ApiError::conflict("lease_lost", "the job is not leased by the supplied owner")
        }
        QueueError::EmptyField(field) => ApiError::validation(
            "invalid_field",
            format!("field `{field}` must not be empty"),
        ),
        QueueError::InvalidMaxAttempts => {
            ApiError::validation("invalid_max_attempts", "max_attempts must be at least one")
        }
        QueueError::InvalidLease => ApiError::validation(
            "invalid_lease",
            "lease_seconds must be a positive whole number",
        ),
        QueueError::CorruptState(_) | QueueError::Store(_) => ApiError::internal(),
    }
}

fn job_json(job: &QueueJob) -> Value {
    let state = match job.state {
        QueueState::Queued => "queued",
        QueueState::Leased => "leased",
        QueueState::Acked => "acked",
        QueueState::Dead => "dead",
    };
    json!({
        "id": job.id,
        "task_id": job.task_id,
        "payload": job.payload,
        "state": state,
        "owner": job.owner,
        "lease_expires_at": job.lease_expires_at,
        "attempts": job.attempts,
        "max_attempts": job.max_attempts,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnqueueBody {
    #[serde(default)]
    job_id: Option<String>,
    #[serde(default)]
    id: Option<String>,
    task_id: String,
    payload: String,
    max_attempts: u32,
}

fn enqueue_job(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let body: EnqueueBody = parse_body(request)?;
    ensure_task_exists(api, &body.task_id)?;
    let id = match (body.job_id, body.id) {
        (Some(job_id), Some(legacy_id)) if job_id != legacy_id => {
            return Err(ApiError::validation(
                "job_id_conflict",
                "job_id and its legacy id alias must match when both are supplied",
            ));
        }
        (Some(job_id), _) | (None, Some(job_id)) => job_id,
        (None, None) => {
            return Err(ApiError::validation(
                "invalid_request",
                "job_id is required",
            ));
        }
    };
    let job = api
        .queue
        .enqueue(&id, &body.task_id, &body.payload, body.max_attempts)
        .map_err(queue_error)?;
    api_json(201, &job_json(&job))
}

fn list_jobs(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let mut jobs = api.queue.list().map_err(queue_error)?;
    if let Some(state) = request.query("state") {
        let filter = match state {
            "queued" => Some(QueueState::Queued),
            "leased" => Some(QueueState::Leased),
            "acked" => Some(QueueState::Acked),
            "dead" => Some(QueueState::Dead),
            _ => {
                return Err(ApiError::validation(
                    "invalid_state",
                    "state must be queued, leased, acked, or dead",
                ))
            }
        };
        jobs.retain(|job| Some(job.state) == filter);
    }
    if let Some(task_id) = request.query("task_id") {
        jobs.retain(|job| job.task_id == task_id);
    }
    let items: Vec<Value> = jobs.iter().map(job_json).collect();
    let page = paginate(request, items)?;
    Ok(Action::Response(Response::json(200, &page)))
}

fn get_job(api: &Api, id: &str) -> Result<Action, ApiError> {
    let job = api
        .queue
        .get(id)
        .map_err(queue_error)?
        .ok_or_else(|| ApiError::not_found("job"))?;
    api_json(200, &job_json(&job))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClaimBody {
    owner: String,
    lease_seconds: u64,
}

fn claim_job(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let body: ClaimBody = parse_body(request)?;
    let job = api
        .queue
        .claim(
            &body.owner,
            now_unix() as i64,
            Duration::from_secs(body.lease_seconds),
        )
        .map_err(queue_error)?;
    match job {
        Some(job) => api_json(200, &job_json(&job)),
        None => Ok(Action::Response(Response::empty(204))),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnerBody {
    owner: String,
}

fn finish_job(api: &Api, request: &Request, id: &str, ack: bool) -> Result<Action, ApiError> {
    let body: OwnerBody = parse_body(request)?;
    let job = if ack {
        api.queue.ack(id, &body.owner, now_unix() as i64)
    } else {
        api.queue.nack(id, &body.owner, now_unix() as i64)
    }
    .map_err(queue_error)?;
    api_json(200, &job_json(&job))
}

fn approval_entry_json(
    entry: &ApprovalEntry,
    job_id: Option<&str>,
    approver_id: Option<&str>,
) -> Value {
    let decision = match entry.state {
        ApprovalState::Allowed => Some("allow"),
        ApprovalState::Denied => Some("deny"),
        _ => None,
    };
    json!({
        "id": entry.request_hash,
        "request_hash": entry.request_hash,
        "job_id": job_id,
        "task_id": entry.task_id,
        "run_id": entry.run_id,
        "expires_at": entry.expires_at,
        "state": entry.state.label(),
        "decision": decision,
        "approver_id": approver_id,
    })
}

fn get_approval_route(api: &Api, task: &str) -> Result<Action, ApiError> {
    let current =
        storage::get_route(&api.config.db_path, task).map_err(|_| ApiError::internal())?;
    let Some(approver_id) = current else {
        return Err(ApiError::not_found("approval route"));
    };
    let etag = approval_route_etag(task, &approver_id);
    api_json(200, &json!({"task_id": task, "approver_id": approver_id})).map(
        |action| match action {
            Action::Response(response) => Action::Response(response.with_header("etag", &etag)),
            other => other,
        },
    )
}

fn approval_route(
    api: &Api,
    request: &Request,
    method: &str,
    task: &str,
) -> Result<Action, ApiError> {
    let current =
        storage::get_route(&api.config.db_path, task).map_err(|_| ApiError::internal())?;
    let current_etag = current
        .as_deref()
        .map(|approver_id| approval_route_etag(task, approver_id));
    if method == "DELETE" {
        let Some(current) = current.as_deref() else {
            return Err(ApiError::not_found("approval route"));
        };
        require_if_match_for_existing(request, current_etag.as_deref())?;
        let removed =
            storage::delete_route(&api.config.db_path, task).map_err(|_| ApiError::internal())?;
        if !removed {
            return Err(ApiError::not_found("approval route"));
        }
        let _ = current;
        return Ok(Action::Response(Response::empty(204)));
    }
    let approver =
        api.config.approver.as_ref().ok_or_else(|| {
            ApiError::new(503, "approver_unavailable", "no approver is configured")
        })?;
    ensure_task_exists(api, task)?;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct RouteBody {
        approver_id: String,
    }
    let body: RouteBody = parse_body(request)?;
    if body.approver_id != approver.id {
        return Err(ApiError::validation(
            "unknown_approver",
            "approver_id does not match the configured approver",
        ));
    }
    if_none_match_blocks(request, current_etag.as_deref())?;
    require_if_match_for_existing(request, current_etag.as_deref())?;
    storage::put_route(&api.config.db_path, task, &body.approver_id)
        .map_err(|_| ApiError::internal())?;
    let etag = approval_route_etag(task, &body.approver_id);
    api_json(
        200,
        &json!({"task_id": task, "approver_id": body.approver_id}),
    )
    .map(|action| match action {
        Action::Response(response) => Action::Response(response.with_header("etag", &etag)),
        other => other,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FleetApprovalBody {
    job_id: String,
    task_id: String,
    run_id: String,
    tool: String,
    risk: String,
}

fn parse_tool_risk(raw: &str) -> Result<ToolRisk, ApiError> {
    match raw {
        "R0" => Ok(ToolRisk::Classified(RiskClass::R0)),
        "R1" => Ok(ToolRisk::Classified(RiskClass::R1)),
        "R2" => Ok(ToolRisk::Classified(RiskClass::R2)),
        "R3" => Ok(ToolRisk::Classified(RiskClass::R3)),
        "R4" => Ok(ToolRisk::Classified(RiskClass::R4)),
        "R5" => Ok(ToolRisk::Classified(RiskClass::R5)),
        "unclassified" => Ok(ToolRisk::Unclassified),
        _ => Err(ApiError::validation(
            "invalid_risk",
            "risk must be R0..R5 or unclassified",
        )),
    }
}

fn parse_policy_level(raw: &str) -> Result<PolicyLevel, ApiError> {
    match raw {
        "L0Local" | "L0" | "l0_local" => Ok(PolicyLevel::L0Local),
        "L1SharedRead" | "L1" | "l1_shared_read" => Ok(PolicyLevel::L1SharedRead),
        "L2Contributor" | "L2" | "l2_contributor" => Ok(PolicyLevel::L2Contributor),
        "L3Maintainer" | "L3" | "l3_maintainer" => Ok(PolicyLevel::L3Maintainer),
        "L4Admin" | "L4" | "l4_admin" => Ok(PolicyLevel::L4Admin),
        "L5Owner" | "L5" | "l5_owner" => Ok(PolicyLevel::L5Owner),
        _ => Err(ApiError::validation(
            "invalid_caller",
            "caller must be L0Local..L5Owner or L0..L5",
        )),
    }
}

fn create_fleet_approval(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let approver =
        api.config.approver.as_ref().ok_or_else(|| {
            ApiError::new(503, "approver_unavailable", "no approver is configured")
        })?;
    let body: FleetApprovalBody = parse_body(request)?;
    if body.job_id.trim().is_empty() || body.run_id.trim().is_empty() || body.tool.trim().is_empty()
    {
        return Err(ApiError::validation(
            "invalid_request",
            "job_id, run_id, and tool must not be empty",
        ));
    }
    ensure_task_exists(api, &body.task_id)?;
    let route =
        storage::get_route(&api.config.db_path, &body.task_id).map_err(|_| ApiError::internal())?;
    if route.is_none() {
        return Err(ApiError::validation(
            "no_approval_route",
            "the task has no approval route",
        ));
    }
    if route.as_deref() != Some(approver.id.as_str()) {
        return Err(ApiError::internal());
    }
    if let Some(existing) = storage::get_fleet_approval_by_job(&api.config.db_path, &body.job_id)
        .map_err(|_| ApiError::internal())?
    {
        if existing.task_id != body.task_id {
            return Err(ApiError::conflict(
                "already_exists",
                "job_id is already associated with a different task",
            ));
        }
        return api_json(
            202,
            &json!({
                "job_id": existing.job_id,
                "task_id": existing.task_id,
                "request_hash": existing.request_hash,
                "approver_id": existing.approver_id,
                "state": "pending",
            }),
        );
    }
    let risk = parse_tool_risk(&body.risk)?;
    let approval_request = approval::request(&body.run_id, &body.task_id, &body.tool, risk);
    let hash = approval::park(&approval_request, &api.config.inbox_dir)
        .map_err(|_| ApiError::internal())?;
    let stored = storage::put_fleet_approval(
        &api.config.db_path,
        &body.job_id,
        &body.task_id,
        &approver.id,
        &hash,
    )
    .map_err(|_| ApiError::conflict("already_exists", "approval request already exists"))?;
    api_json(
        202,
        &json!({
            "job_id": stored.job_id,
            "task_id": stored.task_id,
            "request_hash": stored.request_hash,
            "approver_id": stored.approver_id,
            "state": "pending",
        }),
    )
}

fn refresh_approval(api: &Api, entry: ApprovalEntry) -> Result<ApprovalEntry, ApiError> {
    if entry.state == ApprovalState::TimedOut {
        match api.block_on(approval::expire(
            &*api.store,
            &api.config.inbox_dir,
            &entry.request_hash,
        )) {
            Ok(refreshed) => return Ok(refreshed),
            Err(ResolveError::AlreadyResolved { .. }) => {
                let entries = api
                    .block_on(approval::list_requests(&*api.store, &api.config.inbox_dir))
                    .map_err(|_| ApiError::internal())?;
                if let Some(found) = entries
                    .into_iter()
                    .find(|candidate| candidate.request_hash == entry.request_hash)
                {
                    return Ok(found);
                }
            }
            Err(ResolveError::NotFound(_)) => return Err(ApiError::not_found("approval")),
            Err(_) => return Err(ApiError::internal()),
        }
    }
    Ok(entry)
}

fn list_approvals(api: &Api, request: &Request, workspace: &str) -> Result<Action, ApiError> {
    if !workspace_exists(api, workspace)? {
        return Err(ApiError::not_found("workspace"));
    }
    let entries = api
        .block_on(approval::list_requests(&*api.store, &api.config.inbox_dir))
        .map_err(|_| ApiError::internal())?;
    let mut items = Vec::new();
    for entry in entries {
        let Some(task) = api
            .block_on(TaskStore::get(&*api.store, &entry.task_id))
            .map_err(|_| ApiError::internal())?
        else {
            continue;
        };
        if task.workspace_ref != workspace {
            continue;
        }
        let entry = refresh_approval(api, entry)?;
        let stored = storage::get_fleet_approval_by_hash(&api.config.db_path, &entry.request_hash)
            .map_err(|_| ApiError::internal())?;
        items.push(approval_entry_json(
            &entry,
            stored.as_ref().map(|item| item.job_id.as_str()),
            stored.as_ref().map(|item| item.approver_id.as_str()),
        ));
    }
    let page = paginate(request, items)?;
    Ok(Action::Response(Response::json(200, &page)))
}

fn resolve_approval(
    api: &Api,
    id: &str,
) -> Result<(ApprovalEntry, Option<FleetApproval>), ApiError> {
    let stored = match storage::get_fleet_approval_by_job(&api.config.db_path, id)
        .map_err(|_| ApiError::internal())?
    {
        Some(found) => Some(found),
        None => storage::get_fleet_approval_by_hash(&api.config.db_path, id)
            .map_err(|_| ApiError::internal())?,
    };
    let hash = stored
        .as_ref()
        .map(|item| item.request_hash.as_str())
        .unwrap_or(id);
    let entries = api
        .block_on(approval::list_requests(&*api.store, &api.config.inbox_dir))
        .map_err(|_| ApiError::internal())?;
    let entry = entries
        .into_iter()
        .find(|entry| entry.request_hash == hash)
        .ok_or_else(|| ApiError::not_found("approval"))?;
    let entry = refresh_approval(api, entry)?;
    Ok((entry, stored))
}

fn get_approval(api: &Api, id: &str) -> Result<Action, ApiError> {
    let (entry, stored) = resolve_approval(api, id)?;
    api_json(
        200,
        &approval_entry_json(
            &entry,
            stored.as_ref().map(|item| item.job_id.as_str()),
            stored.as_ref().map(|item| item.approver_id.as_str()),
        ),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionBody {
    decision: String,
}

fn decide_approval(api: &Api, request: &Request, id: &str) -> Result<Action, ApiError> {
    let approver =
        api.config.approver.as_ref().ok_or_else(|| {
            ApiError::new(503, "approver_unavailable", "no approver is configured")
        })?;
    let body: DecisionBody = parse_body(request)?;
    let decision = match body.decision.as_str() {
        "allow" => Decision::Allow,
        "deny" => Decision::Deny,
        _ => {
            return Err(ApiError::validation(
                "invalid_decision",
                "decision must be allow or deny",
            ))
        }
    };
    let (entry, stored) = resolve_approval(api, id)?;
    let Some(stored) = stored else {
        return Err(ApiError::forbidden(
            "not_routed",
            "this approval was not routed through the API",
        ));
    };
    if stored.approver_id != approver.id {
        return Err(ApiError::forbidden(
            "not_approver",
            "this request is routed to a different approver",
        ));
    }
    if entry.state == ApprovalState::TimedOut {
        return Err(ApiError::new(
            410,
            "expired",
            "the approval deadline has passed",
        ));
    }
    match entry.state {
        ApprovalState::Allowed => {
            return if decision == Decision::Allow {
                api_json(
                    200,
                    &approval_entry_json(&entry, Some(&stored.job_id), Some(&stored.approver_id)),
                )
            } else {
                Err(ApiError::conflict(
                    "already_resolved",
                    "the approval was already allowed",
                ))
            };
        }
        ApprovalState::Denied => {
            return if decision == Decision::Deny {
                api_json(
                    200,
                    &approval_entry_json(&entry, Some(&stored.job_id), Some(&stored.approver_id)),
                )
            } else {
                Err(ApiError::conflict(
                    "already_resolved",
                    "the approval was already denied",
                ))
            };
        }
        ApprovalState::TimedOut => {
            return Err(ApiError::new(
                410,
                "expired",
                "the approval deadline has passed",
            ));
        }
        ApprovalState::Pending | ApprovalState::Other(_) => {}
    }
    let resolved = api
        .block_on(approval::resolve(
            &*api.store,
            &api.config.inbox_dir,
            &entry.request_hash,
            decision,
        ))
        .map_err(|error| match error {
            ResolveError::AlreadyResolved { .. } | ResolveError::NotAwaiting(_) => {
                ApiError::conflict("already_resolved", "the approval is no longer pending")
            }
            ResolveError::NotFound(_) => ApiError::not_found("approval"),
            ResolveError::NotExpired { .. } => {
                ApiError::conflict("not_expired", "the approval is still pending")
            }
            ResolveError::Approval(_)
            | ResolveError::Store(_)
            | ResolveError::InvalidRequest(_) => ApiError::internal(),
        })?;
    api_json(
        200,
        &approval_entry_json(&resolved, Some(&stored.job_id), Some(&stored.approver_id)),
    )
}

fn public_event(seq: usize, event: &Event) -> Value {
    let mut value = serde_json::to_value(event).unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.insert("seq".to_owned(), json!(seq));
    }
    value
}

fn list_events(api: &Api, request: &Request, task: &str) -> Result<Action, ApiError> {
    ensure_task_exists(api, task)?;
    let after_seq = match request.query("after_seq") {
        None => 0u64,
        Some(raw) => raw
            .parse::<u64>()
            .map_err(|_| ApiError::bad_request("after_seq must be an unsigned integer"))?,
    };
    let limit = match request.query("limit") {
        None => 100usize,
        Some(raw) => raw
            .parse::<usize>()
            .ok()
            .filter(|value| (1..=500).contains(value))
            .ok_or_else(|| ApiError::bad_request("limit must be an integer from 1 to 500"))?,
    };
    let events = api
        .block_on(api.store.list_by_task(task))
        .map_err(|_| ApiError::internal())?;
    let mut items = Vec::new();
    let mut has_more = false;
    for (index, event) in events.iter().enumerate() {
        let seq = (index + 1) as u64;
        if seq <= after_seq {
            continue;
        }
        if items.len() >= limit {
            has_more = true;
            break;
        }
        items.push(public_event(index + 1, event));
    }
    let next_seq = after_seq + items.len() as u64;
    api_json(
        200,
        &json!({"items": items, "next_seq": next_seq, "has_more": has_more}),
    )
}

fn evaluate_policy(api: &Api, request: &Request, explain: bool) -> Result<Action, ApiError> {
    let _ = api;
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PolicyBody {
        #[serde(alias = "risk_class")]
        risk: String,
        #[serde(alias = "caller_level")]
        caller: String,
    }
    let body: PolicyBody = parse_body(request)?;
    let manifest = PolicyManifest::embedded().map_err(|_| {
        ApiError::new(
            503,
            "policy_unavailable",
            "the embedded policy is unavailable",
        )
    })?;
    let risk = parse_tool_risk(&body.risk)?;
    let caller = parse_policy_level(&body.caller)?;
    if risk == ToolRisk::Unclassified {
        return api_json(
            200,
            &json!({
                "classification": "unclassified",
                "outcome": "unclassified",
                "policy_id": manifest.policy_id,
                "policy_version": manifest.version,
                "policy_digest": manifest.digest,
                "rule_id": null,
                "reason_code": null,
                "explanation": if explain { Some("risk is unclassified; absence of classification is not an allow") } else { None },
            }),
        );
    }
    let rule = manifest.resolve_for(risk, caller).map_err(|_| {
        ApiError::new(
            503,
            "policy_unavailable",
            "no policy rule could be applied to this risk and caller",
        )
    })?;
    let outcome = match rule.outcome {
        PolicyOutcome::Allow => "allow",
        PolicyOutcome::Ask => "ask",
        PolicyOutcome::Deny => "deny",
    };
    let mut value = json!({
        "classification": "classified",
        "outcome": outcome,
        "classification_label": rule.risk_label(),
        "policy_id": manifest.policy_id,
        "policy_version": manifest.version,
        "policy_digest": manifest.digest,
        "rule_id": rule.rule_id,
        "reason_code": rule.reason_code,
        "priority": rule.priority,
    });
    if explain {
        if let Some(object) = value.as_object_mut() {
            object.insert(
                "explanation".to_owned(),
                json!(format!(
                    "policy {} v{} rule {} maps risk {} for caller {:?} to {}",
                    manifest.policy_id,
                    manifest.version,
                    rule.rule_id,
                    rule.risk_label(),
                    caller,
                    outcome
                )),
            );
        }
    }
    Ok(Action::Response(Response::json(200, &value)))
}

fn verify_task_receipts(api: &Api, task: &str) -> Result<VerifyReport, ApiError> {
    ensure_task_exists(api, task)?;
    api.block_on(receipt::verify_path(&api.config.db_path, task))
        .map_err(|_| ApiError::internal())
}

fn get_receipt(api: &Api, task: &str) -> Result<Action, ApiError> {
    let report = verify_task_receipts(api, task)?;
    api_json(200, &report)
}

fn list_receipts(api: &Api, request: &Request, workspace: &str) -> Result<Action, ApiError> {
    if !workspace_exists(api, workspace)? {
        return Err(ApiError::not_found("workspace"));
    }
    let tasks = api
        .block_on(api.store.list_by_workspace(workspace))
        .map_err(|_| ApiError::internal())?;
    let (limit, offset) = limit_cursor(request)?;
    let mut items = Vec::new();
    let mut total = 0usize;
    for task in tasks {
        let report = api
            .block_on(receipt::verify_path(&api.config.db_path, &task.id))
            .map_err(|_| ApiError::internal())?;
        if total >= offset && items.len() < limit {
            items.push(serde_json::to_value(&report).unwrap_or(Value::Null));
        }
        total += 1;
    }
    let next = offset.saturating_add(items.len());
    api_json(
        200,
        &json!({"items": items, "next_cursor": if next < total { Some(next.to_string()) } else { None }}),
    )
}

fn export_receipt(api: &Api, task: &str) -> Result<Action, ApiError> {
    ensure_task_exists(api, task)?;
    let file_name = format!("bundle-{}.json", sha256_hex(task.as_bytes()));
    let path = api.config.control_dir.join("exports").join(&file_name);
    api.block_on(receipt::export_path(&api.config.db_path, task, &path))
        .map_err(|reason| {
            if reason.starts_with("VerifyFailed")
                || reason.starts_with("bundle_")
                || reason.starts_with("policy_unavailable")
            {
                ApiError::conflict("receipt_not_verified", reason)
            } else {
                ApiError::internal()
            }
        })?;
    let bytes = std::fs::read(&path).map_err(|_| ApiError::internal())?;
    let _ = std::fs::remove_file(&path);
    Ok(Action::Response(
        Response::bytes(200, "application/json", bytes).with_header(
            "content-disposition",
            &format!(
                "attachment; filename=\"bundle-{}.json\"",
                sha256_hex(task.as_bytes())
            ),
        ),
    ))
}

fn verify_receipt_bundle(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let value: Value = parse_body(request)?;
    let bytes = serde_json::to_vec(&value)
        .map_err(|_| ApiError::bad_request("bundle is not serializable"))?;
    let name = format!("verify-{}-{}.json", std::process::id(), now_unix());
    let path = api.config.control_dir.join("exports").join(name);
    std::fs::write(&path, bytes).map_err(|_| ApiError::internal())?;
    let report = receipt::verify_bundle_path(&path, None);
    let _ = std::fs::remove_file(&path);
    let report = report.map_err(|_| ApiError::internal())?;
    api_json(200, &report)
}

fn get_operation(api: &Api, id: &str) -> Result<Action, ApiError> {
    let operation = storage::get_operation(&api.config.db_path, id)
        .map_err(|_| ApiError::internal())?
        .ok_or_else(|| ApiError::not_found("operation"))?;
    let mut value = json!({
        "id": operation.id,
        "kind": operation.kind,
        "status": operation.status,
        "subject_id": operation.subject_id,
        "created_at": operation.created_at,
        "updated_at": operation.updated_at,
    });
    if operation.kind == "run.launch" {
        if let Some(object) = value.as_object_mut() {
            object.insert("run_id".to_owned(), json!(operation.subject_id));
        }
    }
    api_json(200, &value)
}

fn store_err(error: StoreError) -> ApiError {
    match error {
        StoreError::NotFound(_) => ApiError::not_found("resource"),
        StoreError::Conflict(_) => ApiError::conflict("already_exists", "resource already exists"),
        StoreError::Serialization(_)
        | StoreError::Sqlite(_)
        | StoreError::Migration(_)
        | StoreError::NotImplemented(_) => ApiError::internal(),
    }
}

fn list_modules(api: &Api, request: &Request) -> Result<Action, ApiError> {
    let modules = api.block_on(api.store.list()).map_err(store_err)?;
    let page = paginate(request, modules)?;
    Ok(Action::Response(Response::json(200, &page)))
}

fn get_module(api: &Api, name: &str) -> Result<Action, ApiError> {
    let module = api
        .block_on(ModuleStore::get(&*api.store, name))
        .map_err(store_err)?
        .ok_or_else(|| ApiError::not_found("module"))?;
    let etag = representation_etag(&module);
    api_json(200, &module).map(|action| match action {
        Action::Response(response) => Action::Response(response.with_header("etag", &etag)),
        other => other,
    })
}

fn put_module(api: &Api, request: &Request, name: &str) -> Result<Action, ApiError> {
    let record: ModuleRecord = parse_body(request)?;
    if record.name != name {
        return Err(ApiError::validation(
            "name_mismatch",
            "module name must match the request path",
        ));
    }
    if record.context_cost_tokens == 0 && record.name.trim().is_empty() {
        return Err(ApiError::validation(
            "invalid_module",
            "module fields are invalid",
        ));
    }
    let existing = api
        .block_on(ModuleStore::get(&*api.store, name))
        .map_err(store_err)?;
    let current_etag = existing.as_ref().map(representation_etag);
    if_none_match_blocks(request, current_etag.as_deref())?;
    require_if_match_for_existing(request, current_etag.as_deref())?;
    api.block_on(api.store.upsert_lock_entry(record.clone()))
        .map_err(store_err)?;
    let etag = representation_etag(&record);
    api_json(200, &record).map(|action| match action {
        Action::Response(response) => Action::Response(response.with_header("etag", &etag)),
        other => other,
    })
}

fn write_sse(stream: &mut TcpStream, event: &str, id: u64, data: &Value) -> std::io::Result<()> {
    let payload = serde_json::to_string(data).unwrap_or_else(|_| "{}".to_owned());
    stream.write_all(format!("id: {id}\nevent: {event}\ndata: {payload}\n\n").as_bytes())?;
    stream.flush()
}

fn write_stream_headers(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache, no-store\r\nX-Accel-Buffering: no\r\nConnection: close\r\n\r\n",
    )?;
    stream.flush()
}

fn write_heartbeat(stream: &mut TcpStream) -> std::io::Result<()> {
    stream.write_all(b": keepalive\n\n")?;
    stream.flush()
}

fn task_terminal(api: &Api, task: &str) -> bool {
    matches!(
        api.block_on(api.store.status_of(task)),
        Ok(Some(status)) if status.is_terminal()
    )
}

fn stream_events(
    api: &Api,
    stream: &mut TcpStream,
    task: &str,
    after_seq: u64,
) -> std::io::Result<()> {
    write_stream_headers(stream)?;
    let mut cursor = after_seq;
    let mut last_write = std::time::Instant::now();
    loop {
        if api.shutdown.load(Ordering::SeqCst) {
            return Ok(());
        }
        let Ok(events) = api.block_on(api.store.list_by_task(task)) else {
            return Ok(());
        };
        let mut wrote = false;
        for (index, event) in events.iter().enumerate() {
            let seq = (index + 1) as u64;
            if seq <= cursor {
                continue;
            }
            let value = public_event(index + 1, event);
            write_sse(stream, &event.event_type, seq, &value)?;
            cursor = seq;
            wrote = true;
        }
        if task_terminal(api, task) {
            let status = api.block_on(api.store.status_of(task)).ok().flatten();
            let end = json!({"status": status.map(|value| format!("{value:?}"))});
            write_sse(stream, "end", cursor, &end)?;
            return Ok(());
        }
        if wrote {
            last_write = std::time::Instant::now();
        } else if last_write.elapsed() >= Duration::from_secs(15) {
            write_heartbeat(stream)?;
            last_write = std::time::Instant::now();
        }
        thread::sleep(Duration::from_millis(250));
    }
}

fn stream_logs(api: &Api, stream: &mut TcpStream, run_id: &str, after: u64) -> std::io::Result<()> {
    write_stream_headers(stream)?;
    let Ok(run_id) = crate::run_registry::RunId::parse(run_id) else {
        return Ok(());
    };
    let mut offset = after;
    let mut last_write = std::time::Instant::now();
    let mut terminal_drained = false;
    loop {
        if api.shutdown.load(Ordering::SeqCst) {
            return Ok(());
        }
        let (log, terminal) = {
            let Ok(registry) = api.registry.lock() else {
                return Ok(());
            };
            let record = match registry.get(&run_id) {
                Ok(Some(record)) => record,
                _ => return Ok(()),
            };
            let log = registry.read_log(&run_id).unwrap_or_default();
            (log, record.state.is_terminal())
        };
        let bytes = log.as_bytes();
        let offset_usize = usize::try_from(offset).unwrap_or(usize::MAX);
        if bytes.len() > offset_usize {
            let chunk = &log[offset_usize..];
            let value = json!({"offset": offset, "chunk": chunk});
            write_sse(stream, "log", offset, &value)?;
            offset = bytes.len() as u64;
            last_write = std::time::Instant::now();
        }
        if terminal {
            if terminal_drained {
                let end = json!({"offset": offset});
                write_sse(stream, "end", offset, &end)?;
                return Ok(());
            }
            terminal_drained = true;
            continue;
        }
        if last_write.elapsed() >= Duration::from_secs(15) {
            write_heartbeat(stream)?;
            last_write = std::time::Instant::now();
        }
        thread::sleep(Duration::from_millis(200));
    }
}

pub fn load_token_from_env_or_file(
    token_file: Option<&Path>,
    env_name: &str,
) -> Result<Vec<u8>, String> {
    let env_value = std::env::var(env_name).ok();
    match (env_value, token_file) {
        (Some(_), Some(_)) => Err(format!("set either {env_name} or --token-file, not both")),
        (Some(value), None) => {
            let trimmed = value.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ') {
                return Err(format!(
                    "{env_name} must be a non-empty token without whitespace"
                ));
            }
            Ok(trimmed.as_bytes().to_vec())
        }
        (None, Some(path)) => {
            let raw = std::fs::read_to_string(path)
                .map_err(|error| format!("read token file `{}`: {error}", path.display()))?;
            let trimmed = raw.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() || trimmed.bytes().any(|b| b.is_ascii_control() || b == b' ') {
                return Err(
                    "token file must contain one non-empty token without whitespace".to_owned(),
                );
            }
            Ok(trimmed.as_bytes().to_vec())
        }
        (None, None) => Err(format!("set {env_name} or pass --token-file")),
    }
}

pub fn default_db_path() -> Result<PathBuf, String> {
    if let Some(value) = std::env::var_os("STELLWERK_DB") {
        if value.as_os_str().is_empty() {
            return Err("STELLWERK_DB is set but empty".to_owned());
        }
        return Ok(PathBuf::from(value));
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|value| !value.as_os_str().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.as_os_str().is_empty())
                .map(|home| PathBuf::from(home).join(".local/state"))
        })
        .ok_or_else(|| "cannot determine a default state directory; pass --db".to_owned())?;
    Ok(state.join("stellwerk/api/api.db"))
}

pub fn serve(
    bind: String,
    db: Option<PathBuf>,
    registry: Option<PathBuf>,
    token_file: Option<&Path>,
    approval_inbox: Option<PathBuf>,
    approver_id: Option<String>,
    approver_token_file: Option<&Path>,
) -> Result<(), String> {
    let db_path = match db {
        Some(path) => path,
        None => default_db_path()?,
    };
    let registry_dir = match registry {
        Some(path) => path,
        None => crate::run_registry::default_registry_dir().map_err(|e| e.to_string())?,
    };
    let inbox_dir = match approval_inbox {
        Some(path) => path,
        None => approval::inbox_dir(std::env::var("STELLWERK_INBOX").ok().as_deref())
            .map_err(|e| e.to_string())?,
    };
    let control_dir = db_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("control");
    let token = load_token_from_env_or_file(token_file, "STELLWERK_API_TOKEN")?;
    let approver_id = approver_id.or_else(|| std::env::var("STELLWERK_APPROVER_ID").ok());
    let approver_token = match (approver_id.clone(), approver_token_file) {
        (Some(_), Some(file)) => Some(load_token_from_env_or_file(
            Some(file),
            "STELLWERK_APPROVER_TOKEN",
        )?),
        (Some(_), None) => {
            if std::env::var("STELLWERK_APPROVER_TOKEN").is_ok() {
                Some(load_token_from_env_or_file(
                    None,
                    "STELLWERK_APPROVER_TOKEN",
                )?)
            } else {
                return Err("set STELLWERK_APPROVER_TOKEN or --approver-token-file when --approver-id is set".to_owned());
            }
        }
        (None, Some(_)) => {
            return Err("pass --approver-id when configuring an approver token".to_owned());
        }
        (None, None) => {
            if std::env::var("STELLWERK_APPROVER_TOKEN").is_ok() {
                return Err(
                    "set STELLWERK_APPROVER_ID when configuring an approver token".to_owned(),
                );
            }
            None
        }
    };
    let approver = match (approver_id, approver_token) {
        (Some(id), Some(token)) => {
            if id.trim().is_empty() {
                return Err("approver id must not be empty".to_owned());
            }
            Some(ApproverConfig { id, token })
        }
        (None, None) => None,
        _ => return Err("approver id and token must be configured together".to_owned()),
    };
    let mut config = ApiConfig::new(bind, db_path, registry_dir, inbox_dir, control_dir, token);
    config.approver = approver;
    let server = ApiServer::start(config)?;
    println!("stellwerk api listening on http://{}", server.endpoint());
    server.wait();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    fn request(target: &str, headers: &[(&str, &str)], body: &[u8]) -> Request {
        Request {
            method: "GET".to_owned(),
            target: target.to_owned(),
            path: target.split('?').next().unwrap_or(target).to_owned(),
            query: target
                .split_once('?')
                .map(|(_, raw)| {
                    raw.split('&')
                        .filter_map(|pair| pair.split_once('='))
                        .map(|(key, value)| (key.to_owned(), value.to_owned()))
                        .collect()
                })
                .unwrap_or_default(),
            headers: headers
                .iter()
                .map(|(key, value)| (key.to_ascii_lowercase(), value.to_string()))
                .collect(),
            body: body.to_vec(),
        }
    }

    #[test]
    fn segments_and_idempotency_rules_are_strict() {
        assert_eq!(segments("/v1/healthz"), vec!["v1", "healthz"]);
        assert_eq!(segments("//v1//meta/"), vec!["v1", "meta"]);
        assert!(segments("/").is_empty());
        assert!(segments("").is_empty());
        assert!(!requires_idempotency("GET", &["v1", "meta"]));
        assert!(!requires_idempotency("GET", &["v1", "workspaces"]));
        assert!(!requires_idempotency(
            "POST",
            &["v1", "policies", "evaluate"]
        ));
        assert!(!requires_idempotency(
            "POST",
            &["v1", "policies", "explain"]
        ));
        assert!(!requires_idempotency("POST", &["v1", "receipts", "verify"]));
        assert!(requires_idempotency(
            "POST",
            &["v1", "workspaces", "ws", "runs"]
        ));
        assert!(requires_idempotency(
            "PUT",
            &["v1", "modules", "lint", "lock-entry"]
        ));
        assert!(requires_idempotency(
            "PATCH",
            &["v1", "policies", "evaluate"]
        ));
        assert!(requires_idempotency(
            "DELETE",
            &["v1", "fleet", "tasks", "t", "approval-route"]
        ));
    }

    #[test]
    fn pagination_cursor_and_body_parsers_cover_limits() {
        let defaults = request("/v1/workspaces", &[], b"");
        assert_eq!(limit_cursor(&defaults).expect("default cursor"), (50, 0));
        let explicit = request("/v1/workspaces?limit=2&cursor=1", &[], b"");
        assert_eq!(limit_cursor(&explicit).expect("explicit cursor"), (2, 1));
        for target in [
            "/x?limit=0",
            "/x?limit=201",
            "/x?limit=nope",
            "/x?cursor=nope",
            "/x?cursor=-1",
        ] {
            assert!(
                limit_cursor(&request(target, &[], b"")).is_err(),
                "{target}"
            );
        }

        let first = paginate(&request("/x?limit=2", &[], b""), vec![1, 2, 3]).expect("page");
        assert_eq!(first["items"], json!([1, 2]));
        assert_eq!(first["next_cursor"], json!("2"));
        let second =
            paginate(&request("/x?limit=2&cursor=2", &[], b""), vec![1, 2, 3]).expect("last page");
        assert_eq!(second["items"], json!([3]));
        assert_eq!(second["next_cursor"], Value::Null);
        let exact = paginate(&request("/x?limit=3", &[], b""), vec![1, 2, 3]).expect("exact");
        assert_eq!(exact["items"], json!([1, 2, 3]));
        assert_eq!(exact["next_cursor"], Value::Null);

        let stream = request("/x?after_seq=4", &[("Last-Event-ID", "7")], b"");
        assert_eq!(stream_cursor(&stream, "after_seq").expect("header"), 7);
        let query = request("/x?after_seq=4", &[], b"");
        assert_eq!(stream_cursor(&query, "after_seq").expect("query"), 4);
        let none = request("/x", &[], b"");
        assert_eq!(stream_cursor(&none, "after_seq").expect("none"), 0);
        assert!(stream_cursor(&request("/x?after_seq=no", &[], b""), "after_seq").is_err());
        assert!(
            stream_cursor(&request("/x", &[("Last-Event-ID", "no")], b""), "after_seq").is_err()
        );

        let json_request = request(
            "/x",
            &[("Content-Type", "application/json; charset=utf-8")],
            br#"{"a":1}"#,
        );
        let parsed: Value = parse_body(&json_request).expect("json");
        assert_eq!(parsed["a"], 1);
        let vendor = request(
            "/x",
            &[("Content-Type", "application/vnd.stellwerk+json")],
            br#"{"a":2}"#,
        );
        let parsed: Value = parse_body(&vendor).expect("vendor json");
        assert_eq!(parsed["a"], 2);
        assert_eq!(
            parse_body::<Value>(&request(
                "/x",
                &[("Content-Type", "text/plain")],
                br#"{"a":1}"#,
            ))
            .expect_err("media type")
            .status,
            415
        );
        assert_eq!(
            parse_body::<Value>(&request(
                "/x",
                &[("Content-Type", "application/json")],
                br#"not json"#,
            ))
            .expect_err("bad json")
            .status,
            400
        );
        let at_limit = vec![b' '; JSON_LIMIT];
        assert_eq!(
            parse_body::<Value>(&request(
                "/x",
                &[("Content-Type", "application/json")],
                &at_limit,
            ))
            .expect_err("at limit")
            .status,
            400
        );
        let over_limit = vec![b' '; JSON_LIMIT + 1];
        assert_eq!(
            parse_body::<Value>(&request(
                "/x",
                &[("Content-Type", "application/json")],
                &over_limit,
            ))
            .expect_err("over limit")
            .status,
            413
        );
    }

    #[test]
    fn risk_and_policy_names_parse_every_named_variant() {
        for risk in ["R0", "R1", "R2", "R3", "R4", "R5", "unclassified"] {
            assert!(parse_tool_risk(risk).is_ok(), "{risk}");
        }
        assert_eq!(
            parse_tool_risk("unknown").expect_err("risk").code,
            "invalid_risk"
        );
        for caller in [
            "L0Local",
            "L0",
            "l0_local",
            "L1SharedRead",
            "L1",
            "l1_shared_read",
            "L2Contributor",
            "L2",
            "l2_contributor",
            "L3Maintainer",
            "L3",
            "l3_maintainer",
            "L4Admin",
            "L4",
            "l4_admin",
            "L5Owner",
            "L5",
            "l5_owner",
        ] {
            assert!(parse_policy_level(caller).is_ok(), "{caller}");
        }
        assert_eq!(
            parse_policy_level("owner").expect_err("caller").code,
            "invalid_caller"
        );
    }

    #[test]
    fn etags_and_time_are_not_placeholders() {
        let expected = sha256_hex(b"approval-route\ntask-1\nalice");
        assert_eq!(
            approval_route_etag("task-1", "alice"),
            format!("\"{expected}\"")
        );
        let serialized = serde_json::to_vec("value").expect("serialize");
        let expected = sha256_hex(&serialized);
        assert_eq!(representation_etag(&"value"), format!("\"{expected}\""));
        assert!(now_unix() > 1_700_000_000);
    }

    #[test]
    fn registry_errors_map_to_distinct_http_errors() {
        let cases = [
            (
                crate::run_registry::RegistryError::NotFound("x".to_owned()),
                404,
                "not_found",
            ),
            (
                crate::run_registry::RegistryError::NoLog("x".to_owned()),
                404,
                "not_found",
            ),
            (
                crate::run_registry::RegistryError::Invalid("x".to_owned()),
                404,
                "not_found",
            ),
            (
                crate::run_registry::RegistryError::Unavailable("x".to_owned()),
                500,
                "internal_error",
            ),
        ];
        for (error, status, code) in cases {
            let mapped = registry_err(error);
            assert_eq!((mapped.status, mapped.code), (status, code));
        }
    }

    #[test]
    fn stream_helpers_write_the_wire_protocol() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let mut client = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("timeout");
        let (mut server, _) = listener.accept().expect("accept");
        write_stream_headers(&mut server).expect("headers");
        write_heartbeat(&mut server).expect("heartbeat");
        write_sse(&mut server, "log", 7, &json!({"x":1})).expect("sse");
        drop(server);
        let mut raw = Vec::new();
        client.read_to_end(&mut raw).expect("read");
        assert_eq!(
            String::from_utf8(raw).expect("utf8"),
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache, no-store\r\nX-Accel-Buffering: no\r\nConnection: close\r\n\r\n: keepalive\n\nid: 7\nevent: log\ndata: {\"x\":1}\n\n"
        );
    }

    #[test]
    fn public_run_serializes_all_fields() {
        let record = crate::run_registry::RunRecord {
            run_id: crate::run_registry::RunId::parse("r-1").expect("run id"),
            task_id: "task-1".to_owned(),
            pid: Some(11),
            pgid: Some(12),
            pid_start_ticks: Some(13),
            state: crate::run_registry::RunState::Exited,
            cleanup: crate::run_registry::CleanupState::Done,
            paths: crate::run_registry::RunPaths {
                run_root: PathBuf::from("/tmp/run"),
                workspace: PathBuf::from("/tmp/workspace"),
                tmp: PathBuf::from("/tmp/tmp"),
                socket_dir: PathBuf::from("/tmp/socket"),
                receipt_store: PathBuf::from("/tmp/receipts"),
                ledger: PathBuf::from("/tmp/ledger"),
                log: PathBuf::from("/tmp/log"),
            },
            sandbox: "bubblewrap".to_owned(),
            started_at: "start".to_owned(),
            cancel_requested_at: Some("cancel".to_owned()),
            finished_at: Some("finish".to_owned()),
            exit_code: Some(0),
            detail: Some("detail".to_owned()),
        };
        let value = public_run(&record);
        assert_eq!(value["run_id"], "r-1");
        assert_eq!(value["task_id"], "task-1");
        assert_eq!(value["state"], "Exited");
        assert_eq!(value["sandbox"], "bubblewrap");
        assert_eq!(value["exit_code"], 0);
        assert_eq!(value["detail"], "detail");
    }

    #[test]
    fn preconditions_member_json_and_enrollment_errors_are_explicit() {
        let listed = request("/x", &[("If-None-Match", "\"other\", \"current\"")], b"");
        assert_eq!(
            if_none_match_blocks(&listed, Some("\"current\""))
                .expect_err("matching list")
                .status,
            412
        );
        assert!(if_none_match_blocks(&listed, Some("\"unrelated\"")).is_ok());
        assert!(if_none_match_blocks(&listed, None).is_ok());
        let star = request("/x", &[("If-None-Match", "*")], b"");
        assert_eq!(
            if_none_match_blocks(&star, Some("\"current\""))
                .expect_err("star existing")
                .status,
            412
        );
        assert!(if_none_match_blocks(&star, None).is_ok());
        assert!(if_none_match_blocks(&request("/x", &[], b""), Some("\"current\"")).is_ok());

        let record = stellwerk_task::fleet::EnrollmentRecord {
            member_id: "m-1".to_owned(),
            identity: "worker".to_owned(),
            capabilities: std::collections::BTreeSet::from(["build".to_owned()]),
            public_key: "00".repeat(32),
            expires_at_unix: 42,
        };
        let member = EnrolledMember {
            record,
            signature: "sig".to_owned(),
        };
        let value = member_json(&member);
        assert_eq!(value["member_id"], "m-1");
        assert_eq!(value["identity"], "worker");
        assert_eq!(value["capabilities"], json!(["build"]));
        assert_eq!(value["public_key"], "00".repeat(32));
        assert_eq!(value["signature"], "sig");
        assert_eq!(value["expires_at_unix"], 42);

        assert_eq!(
            enroll_error(EnrollmentError::Store("UNIQUE constraint".to_owned())).status,
            409
        );
        assert_eq!(
            enroll_error(EnrollmentError::Store("disk full".to_owned())).status,
            500
        );
        assert_eq!(enroll_error(EnrollmentError::Unsigned).status, 422);
    }

    #[test]
    fn token_loader_reads_trimmed_env_and_file_and_rejects_invalid_values() {
        let variable = format!("STELLWERK_TEST_TOKEN_{}", std::process::id());
        let root = std::env::temp_dir().join(format!(
            "stellwerk-token-test-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&root).expect("dir");
        let valid = root.join("valid-token");
        std::fs::write(&valid, b"file-token\r\n").expect("write");
        let check = |value: &str| {
            std::env::set_var(&variable, value);
            load_token_from_env_or_file(None, &variable)
        };
        assert_eq!(check("env-token\n").expect("env"), b"env-token");
        assert!(check("").is_err());
        assert!(check("has space").is_err());
        assert!(check("has\u{0001}control").is_err());
        std::env::remove_var(&variable);
        assert_eq!(
            load_token_from_env_or_file(Some(&valid), &variable).expect("file"),
            b"file-token"
        );
        let empty_file = root.join("empty-token");
        std::fs::write(&empty_file, b"\r\n").expect("write empty");
        assert!(load_token_from_env_or_file(Some(&empty_file), &variable).is_err());
        let spaced_file = root.join("spaced-token");
        std::fs::write(&spaced_file, b"file token").expect("write spaced");
        assert!(load_token_from_env_or_file(Some(&spaced_file), &variable).is_err());
        assert!(load_token_from_env_or_file(None, &variable).is_err());
        std::env::set_var(&variable, "env-token");
        assert!(load_token_from_env_or_file(Some(&valid), &variable).is_err());
        std::env::remove_var(&variable);
        let _ = std::fs::remove_dir_all(root);
    }
}
