use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use stellwerk_cli::api::{ApiConfig, ApiServer, ApproverConfig, DetachedRunLauncher, RunLauncher};
use stellwerk_core::contract::{Event, EventRisk, EventSource, TaskStatus};
use stellwerk_store::{EventStore, SqliteStore, TaskStore};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct FakeLauncher;
struct FailingLauncher;
impl RunLauncher for FailingLauncher {
    fn launch(&self, _task_file: &std::path::Path) -> Result<String, String> {
        Err("launcher unavailable".to_owned())
    }
}

impl RunLauncher for FakeLauncher {
    fn launch(&self, _task_file: &std::path::Path) -> Result<String, String> {
        Ok(format!(
            "r-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ))
    }
}

fn start_with_launcher(launcher: Arc<dyn RunLauncher>) -> (ApiServer, TempRoot) {
    let root = temp_root();
    let mut config = ApiConfig::new(
        "127.0.0.1:0",
        root.0.join("api.db"),
        root.0.join("runs"),
        root.0.join("inbox"),
        root.0.join("control"),
        b"operator-token".to_vec(),
    );
    config.approver = Some(ApproverConfig {
        id: "alice".to_owned(),
        token: b"approver-token".to_vec(),
    });
    let server = ApiServer::start_with_launcher(config, launcher).expect("start");
    (server, root)
}

struct TempRoot(PathBuf);
impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_root() -> TempRoot {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|v| v.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!(
        "stellwerk-api-test-{}-{nanos}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&root).expect("temp root");
    TempRoot(root)
}

fn start_with_token(token: &[u8]) -> (ApiServer, TempRoot) {
    let root = temp_root();
    let mut config = ApiConfig::new(
        "127.0.0.1:0",
        root.0.join("nested").join("api.db"),
        root.0.join("runs"),
        root.0.join("inbox"),
        root.0.join("control"),
        token.to_vec(),
    );
    config.approver = Some(ApproverConfig {
        id: "alice".to_owned(),
        token: b"approver-token".to_vec(),
    });
    let server = ApiServer::start_with_launcher(config, Arc::new(FakeLauncher)).expect("start");
    (server, root)
}

fn start() -> (ApiServer, TempRoot) {
    start_with_token(b"operator-token")
}

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| {
            panic!(
                "response was not JSON ({}): {}",
                self.status,
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

fn send(
    addr: SocketAddr,
    method: &str,
    target: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: Option<&str>,
) -> Reply {
    send_with_content_type(
        addr,
        method,
        target,
        token,
        extra,
        body,
        Some("application/json"),
    )
}

fn send_with_content_type(
    addr: SocketAddr,
    method: &str,
    target: &str,
    token: Option<&str>,
    extra: &[(&str, &str)],
    body: Option<&str>,
    content_type: Option<&str>,
) -> Reply {
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect");
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let body = body.unwrap_or("");
    let mut request = format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\n");
    if let Some(token) = token {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    if !body.is_empty() {
        if let Some(content_type) = content_type {
            request.push_str(&format!("Content-Type: {content_type}\r\n"));
        }
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    for (name, value) in extra {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).expect("write request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header terminator");
    let head = std::str::from_utf8(&raw[..split]).expect("response head");
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .expect("status line");
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_owned(), value.trim().to_owned()))
        .collect();
    Reply {
        status,
        headers,
        body: raw[split + 4..].to_vec(),
    }
}

fn task_body() -> String {
    json!({
        "task": {
            "id": "api-task-1",
            "goal": "verify API",
            "workspace_ref": "ws",
            "model_ref": "m",
            "packet": "P/1",
            "profile": "pi",
            "evidence_policy": "e",
            "limits": {
                "max_files": 1,
                "max_diff_lines": 1,
                "timeout_seconds": 30,
                "max_retries": 0,
                "context_budget_tokens": 1,
                "data_class": "internal"
            }
        }
    })
    .to_string()
}

fn api_event(id: &str, event_type: &str, payload: &[(&str, &str)]) -> Event {
    let mut fields = BTreeMap::new();
    for (key, value) in payload {
        fields.insert((*key).to_owned(), (*value).to_owned());
    }
    Event {
        id: id.to_owned(),
        source: EventSource::System,
        event_type: event_type.to_owned(),
        actor: "module".to_owned(),
        workspace: Some("/tmp/work".to_owned()),
        risk: EventRisk::NotApplicable,
        payload: fields,
        ts: "2026-12-09T00:00:00Z".to_owned(),
    }
}

#[test]
fn api_auth_policy_and_problem_contracts() {
    let (server, _root) = start();
    let addr = server.endpoint();

    let health = send(addr, "GET", "/v1/healthz", None, &[], None);
    assert_eq!(health.status, 200);

    let unauthorized = send(addr, "GET", "/v1/meta", None, &[], None);
    assert_eq!(unauthorized.status, 401);
    assert_eq!(unauthorized.json()["code"], "unauthorized");
    assert!(unauthorized
        .header("content-type")
        .unwrap_or("")
        .starts_with("application/problem+json"));

    let op = send(addr, "GET", "/v1/whoami", Some("operator-token"), &[], None);
    assert_eq!(op.json()["subject"], "operator");
    assert_eq!(op.json()["role"], "operator");
    let ap = send(addr, "GET", "/v1/whoami", Some("approver-token"), &[], None);
    assert_eq!(ap.json()["subject"], "approver");
    assert_eq!(ap.json()["role"], "approver");

    let forbidden = send(
        addr,
        "GET",
        "/v1/fleet/jobs",
        Some("approver-token"),
        &[],
        None,
    );
    assert_eq!(forbidden.status, 403);

    let unauthenticated = send(addr, "GET", "/v1/meta", None, &[], None);
    assert_eq!(unauthenticated.status, 401);
    assert_eq!(unauthenticated.header("www-authenticate"), Some("Bearer"));

    let unclassified = send(
        addr,
        "POST",
        "/v1/policies/explain",
        Some("operator-token"),
        &[],
        Some(r#"{"risk":"unclassified","caller":"L5Owner"}"#),
    );
    assert_eq!(unclassified.status, 200);
    assert_eq!(unclassified.json()["outcome"], "unclassified");

    let classified = send(
        addr,
        "POST",
        "/v1/policies/evaluate",
        Some("operator-token"),
        &[],
        Some(r#"{"risk":"R1","caller":"L2Contributor"}"#),
    );
    assert_eq!(classified.status, 200);
    assert_eq!(classified.json()["classification"], "classified");

    let padded = format!(
        "{} {{\"risk\":\"R1\",\"caller\":\"L2Contributor\"}}",
        " ".repeat(4096)
    );
    let accepted_within_limit = send(
        addr,
        "POST",
        "/v1/policies/evaluate",
        Some("operator-token"),
        &[],
        Some(&padded),
    );
    assert_eq!(accepted_within_limit.status, 200);

    let invalid = send(
        addr,
        "POST",
        "/v1/policies/evaluate",
        Some("operator-token"),
        &[],
        Some(r#"{"risk":"R1","caller":"nobody"}"#),
    );
    assert_eq!(invalid.status, 422);
    assert_eq!(invalid.json()["code"], "invalid_caller");
}

#[test]
fn api_idempotency_key_boundaries_reject_only_invalid_values() {
    let (server, _root) = start_with_launcher(Arc::new(FakeLauncher));
    let addr = server.endpoint();
    let op = Some("operator-token");
    let body = task_body();
    for (key, expected) in [
        (String::new(), 422),
        ("a".repeat(200), 202),
        ("b".repeat(201), 422),
        ("not visible@key".to_owned(), 422),
    ] {
        let reply = send(
            addr,
            "POST",
            "/v1/workspaces/ws/runs",
            op,
            &[("Idempotency-Key", &key)],
            Some(&body),
        );
        assert_eq!(reply.status, expected, "key length {}", key.len());
        if expected == 422 {
            assert_eq!(reply.json()["code"], "invalid_idempotency_key");
        }
    }
}

#[test]
fn api_mutations_idempotency_and_etags() {
    let (server, _root) = start();
    let addr = server.endpoint();
    let op = Some("operator-token");
    let body = task_body();

    let no_type = send_with_content_type(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "no-type-1")],
        Some(&body),
        None,
    );
    assert_eq!(no_type.status, 415);
    assert_eq!(no_type.json()["code"], "unsupported_media_type");

    let missing_key = send(addr, "POST", "/v1/workspaces/ws/runs", op, &[], Some(&body));
    assert_eq!(missing_key.status, 400);
    assert_eq!(missing_key.json()["code"], "idempotency_key_required");

    let created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "run-1")],
        Some(&body),
    );
    assert_eq!(
        created.status,
        202,
        "{}",
        String::from_utf8_lossy(&created.body)
    );
    assert_eq!(created.json()["status"], "accepted");
    assert!(created.header("location").is_some());

    let replay = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "run-1")],
        Some(&body),
    );
    assert_eq!(replay.status, 202);
    assert_eq!(replay.json(), created.json());

    let conflict = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "run-1")],
        Some(&body.replace("verify API", "different")),
    );
    assert_eq!(conflict.status, 409);
    assert_eq!(conflict.json()["code"], "idempotency_conflict");

    let duplicate = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "run-2")],
        Some(&body),
    );
    assert_eq!(duplicate.status, 409);
    assert_eq!(duplicate.json()["code"], "already_exists");

    let missing_job_id = send(
        addr,
        "POST",
        "/v1/fleet/jobs",
        op,
        &[("Idempotency-Key", "job-no-id")],
        Some(r#"{"task_id":"api-task-1","payload":"payload","max_attempts":1}"#),
    );
    assert_eq!(missing_job_id.status, 422);
    assert_eq!(missing_job_id.json()["code"], "invalid_request");

    let invalid_state = send(addr, "GET", "/v1/fleet/jobs?state=bogus", op, &[], None);
    assert_eq!(invalid_state.status, 422);
    assert_eq!(invalid_state.json()["code"], "invalid_state");

    let job = json!({
        "job_id": "job-1",
        "task_id": "api-task-1",
        "payload": "payload",
        "max_attempts": 2
    })
    .to_string();
    let enqueued = send(
        addr,
        "POST",
        "/v1/fleet/jobs",
        op,
        &[("Idempotency-Key", "job-1-key")],
        Some(&job),
    );
    assert_eq!(enqueued.status, 201);
    assert_eq!(enqueued.json()["id"], "job-1");
    let claim = send(
        addr,
        "POST",
        "/v1/fleet/queue/claim",
        op,
        &[("Idempotency-Key", "claim-1")],
        Some(r#"{"owner":"w1","lease_seconds":60}"#),
    );
    assert_eq!(claim.status, 200);
    assert_eq!(claim.json()["state"], "leased");
    let wrong_ack = send(
        addr,
        "POST",
        "/v1/fleet/jobs/job-1/ack",
        op,
        &[("Idempotency-Key", "ack-1")],
        Some(r#"{"owner":"other"}"#),
    );
    assert_eq!(wrong_ack.status, 409);
    assert_eq!(wrong_ack.json()["code"], "lease_lost");
    let ack = send(
        addr,
        "POST",
        "/v1/fleet/jobs/job-1/ack",
        op,
        &[("Idempotency-Key", "ack-2")],
        Some(r#"{"owner":"w1"}"#),
    );
    assert_eq!(ack.status, 200);
    assert_eq!(ack.json()["state"], "acked");

    let module = json!({
        "name": "lint",
        "kind": "skill",
        "risk": null,
        "source": {"git": "https://example.invalid/repo", "rev": "abc"},
        "command": null,
        "tools": [],
        "context_cost_tokens": 100
    })
    .to_string();
    let first = send(
        addr,
        "PUT",
        "/v1/modules/lint/lock-entry",
        op,
        &[("Idempotency-Key", "module-1")],
        Some(&module),
    );
    assert_eq!(first.status, 200);
    let blank_name = json!({
        "name": " ",
        "kind": "skill",
        "risk": null,
        "source": {"git": "https://example.invalid/repo", "rev": "abc"},
        "command": null,
        "tools": [],
        "context_cost_tokens": 0
    })
    .to_string();
    let blank_rejected = send(
        addr,
        "PUT",
        "/v1/modules/%20/lock-entry",
        op,
        &[("Idempotency-Key", "module-blank")],
        Some(&blank_name),
    );
    assert_eq!(blank_rejected.status, 422);
    assert_eq!(blank_rejected.json()["code"], "invalid_module");
    let etag = first.header("etag").expect("ETag").to_owned();
    let none_match = send(
        addr,
        "PUT",
        "/v1/modules/lint/lock-entry",
        op,
        &[
            ("Idempotency-Key", "module-none-match"),
            ("If-None-Match", "*"),
        ],
        Some(&module),
    );
    assert_eq!(none_match.status, 412);
    let get = send(addr, "GET", "/v1/modules/lint", op, &[], None);
    assert_eq!(get.header("etag"), Some(etag.as_str()));
    let missing_precondition = send(
        addr,
        "PUT",
        "/v1/modules/lint/lock-entry",
        op,
        &[("Idempotency-Key", "module-2")],
        Some(&module),
    );
    assert_eq!(missing_precondition.status, 428);
    let stale = send(
        addr,
        "PUT",
        "/v1/modules/lint/lock-entry",
        op,
        &[("Idempotency-Key", "module-3"), ("If-Match", "\"stale\"")],
        Some(&module),
    );
    assert_eq!(stale.status, 412);
    let updated = module.replace("100", "200");
    let ok = send(
        addr,
        "PUT",
        "/v1/modules/lint/lock-entry",
        op,
        &[("Idempotency-Key", "module-4"), ("If-Match", &etag)],
        Some(&updated),
    );
    assert_eq!(ok.status, 200);
    assert_ne!(ok.header("etag"), Some(etag.as_str()));
    let zero_cost = json!({
        "name": "zero-cost",
        "kind": "skill",
        "risk": null,
        "source": {"git": "https://example.invalid/repo", "rev": "abc"},
        "command": null,
        "tools": [],
        "context_cost_tokens": 0
    })
    .to_string();
    let zero_cost_saved = send(
        addr,
        "PUT",
        "/v1/modules/zero-cost/lock-entry",
        op,
        &[("Idempotency-Key", "module-zero")],
        Some(&zero_cost),
    );
    assert_eq!(zero_cost_saved.status, 200);
}

#[test]
fn api_approval_flow_and_event_log() {
    let (server, root) = start();
    let addr = server.endpoint();
    let op = Some("operator-token");
    let approver = Some("approver-token");
    let body = task_body();

    let created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "approval-run")],
        Some(&body),
    );
    assert_eq!(created.status, 202);
    let task = send(
        addr,
        "GET",
        "/v1/workspaces/ws/tasks/api-task-1",
        op,
        &[],
        None,
    );
    assert_eq!(task.status, 200);
    assert_eq!(task.json()["status"], "Draft");

    let store = SqliteStore::open(&root.0.join("nested").join("api.db")).expect("store");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(store.update_status("api-task-1", TaskStatus::AwaitingHumanValidation))
        .expect("set awaiting");
    let task = send(
        addr,
        "GET",
        "/v1/workspaces/ws/tasks/api-task-1",
        op,
        &[],
        None,
    );
    assert_eq!(task.json()["status"], "AwaitingHumanValidation");

    let no_route = send(
        addr,
        "POST",
        "/v1/fleet/approval-requests",
        op,
        &[("Idempotency-Key", "approval-no-route")],
        Some(
            r#"{"job_id":"job-a","task_id":"api-task-1","run_id":"r-a","tool":"echo","risk":"R3"}"#,
        ),
    );
    assert_eq!(no_route.status, 422);
    assert_eq!(no_route.json()["code"], "no_approval_route");

    let route = send(
        addr,
        "PUT",
        "/v1/fleet/tasks/api-task-1/approval-route",
        op,
        &[("Idempotency-Key", "approval-route")],
        Some(r#"{"approver_id":"alice"}"#),
    );
    assert_eq!(route.status, 200);
    let route_etag = route.header("etag").expect("route etag").to_owned();
    let route_get = send(
        addr,
        "GET",
        "/v1/fleet/tasks/api-task-1/approval-route",
        op,
        &[],
        None,
    );
    assert_eq!(route_get.status, 200);
    assert_eq!(route_get.json()["approver_id"], "alice");
    assert_eq!(route_get.header("etag"), Some(route_etag.as_str()));

    let request = send(
        addr,
        "POST",
        "/v1/fleet/approval-requests",
        op,
        &[("Idempotency-Key", "approval-request")],
        Some(
            r#"{"job_id":"job-a","task_id":"api-task-1","run_id":"r-a","tool":"echo","risk":"R3"}"#,
        ),
    );
    assert_eq!(
        request.status,
        202,
        "{}",
        String::from_utf8_lossy(&request.body)
    );
    let request_json = request.json();
    let hash = request_json["request_hash"]
        .as_str()
        .expect("hash")
        .to_owned();
    assert_eq!(request_json["state"], "pending");

    let listed = send(addr, "GET", "/v1/workspaces/ws/approvals", op, &[], None);
    assert_eq!(
        listed.status,
        200,
        "{}",
        String::from_utf8_lossy(&listed.body)
    );
    let items = listed.json()["items"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(items
        .iter()
        .any(|item| item["id"] == hash.as_str() && item["state"] == "pending"));

    let operator_decision = send(
        addr,
        "POST",
        &format!("/v1/approvals/{hash}/decision"),
        op,
        &[("Idempotency-Key", "operator-decision")],
        Some(r#"{"decision":"allow"}"#),
    );
    assert_eq!(operator_decision.status, 403);
    assert_eq!(operator_decision.json()["code"], "not_approver");

    let decision = send(
        addr,
        "POST",
        &format!("/v1/approvals/{hash}/decision"),
        approver,
        &[("Idempotency-Key", "approver-decision")],
        Some(r#"{"decision":"allow"}"#),
    );
    assert_eq!(
        decision.status,
        200,
        "{}",
        String::from_utf8_lossy(&decision.body)
    );
    assert_eq!(decision.json()["state"], "allowed");
    assert_eq!(decision.json()["decision"], "allow");

    let resolved = send(addr, "GET", &format!("/v1/approvals/{hash}"), op, &[], None);
    assert_eq!(resolved.json()["state"], "allowed");
    let opposite = send(
        addr,
        "POST",
        &format!("/v1/approvals/{hash}/decision"),
        approver,
        &[("Idempotency-Key", "approver-decision-2")],
        Some(r#"{"decision":"deny"}"#),
    );
    assert_eq!(opposite.status, 409);
    assert_eq!(opposite.json()["code"], "already_resolved");

    let events = send(addr, "GET", "/v1/tasks/api-task-1/events", op, &[], None);
    assert_eq!(events.status, 200);
    let event_json = events.json();
    assert!(event_json["items"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .any(|event| event["event_type"] == "approval.resolved"));
    assert_eq!(event_json["items"][0]["seq"], 1);

    let no_precondition = send(
        addr,
        "DELETE",
        "/v1/fleet/tasks/api-task-1/approval-route",
        op,
        &[("Idempotency-Key", "delete-route-no-precondition")],
        None,
    );
    assert_eq!(no_precondition.status, 428);
    let deleted = send(
        addr,
        "DELETE",
        "/v1/fleet/tasks/api-task-1/approval-route",
        op,
        &[
            ("Idempotency-Key", "delete-route"),
            ("If-Match", &route_etag),
        ],
        None,
    );
    assert_eq!(deleted.status, 204);
}

#[test]
fn api_rejects_missing_and_malformed_bearer_tokens() {
    let (server, _root) = start();
    let addr = server.endpoint();
    let empty = send(addr, "GET", "/v1/meta", Some(""), &[], None);
    assert_eq!(empty.status, 401);
    assert_eq!(empty.json()["detail"], "the bearer token is missing");

    let (server, _root) = start_with_token(b"config token");
    let addr = server.endpoint();
    let spaced = send(addr, "GET", "/v1/whoami", Some("config token"), &[], None);
    assert_eq!(spaced.status, 401);
    assert_eq!(spaced.json()["detail"], "the bearer token is invalid");
}

#[test]
fn api_server_drop_closes_listener() {
    let (server, _root) = start();
    let addr = server.endpoint();
    std::thread::sleep(Duration::from_millis(50));
    let health = send(addr, "GET", "/v1/healthz", None, &[], None);
    assert_eq!(health.status, 200);
    drop(server);
    assert!(TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_err());
}

#[test]
fn api_server_wait_blocks_while_running() {
    let (server, _root) = start();
    let addr = server.endpoint();
    let _waiter = std::thread::spawn(move || server.wait());
    std::thread::sleep(Duration::from_millis(150));
    let health = send(addr, "GET", "/v1/healthz", None, &[], None);
    assert_eq!(health.status, 200);
}

#[test]
fn detached_launcher_reports_missing_task_file() {
    let root = temp_root();
    let launcher = DetachedRunLauncher::new(root.0.join("runs"));
    let error = launcher
        .launch(&root.0.join("missing-task.json"))
        .expect_err("missing task file must fail");
    assert!(error.contains("task file"), "unexpected error: {error}");
}

#[test]
fn api_routes_cover_metadata_listings_and_missing_resources() {
    let (server, root) = start();
    let addr = server.endpoint();
    let op = Some("operator-token");

    let ready = send(addr, "GET", "/v1/readyz", None, &[], None);
    assert_eq!(ready.status, 200);
    assert_eq!(ready.json()["status"], "ready");
    let meta = send(addr, "GET", "/v1/meta", op, &[], None);
    assert_eq!(meta.json()["api_version"], "v1");
    let tokens = send(addr, "GET", "/v1/tokens", op, &[], None);
    assert_eq!(tokens.json()["items"].as_array().map(Vec::len), Some(2));
    let openapi = send(addr, "GET", "/v1/openapi.json", op, &[], None);
    assert_eq!(openapi.status, 200);
    assert!(openapi.json()["paths"]["/v1/healthz"].is_object());
    let empty_workspaces = send(addr, "GET", "/v1/workspaces", op, &[], None);
    assert_eq!(empty_workspaces.status, 200);
    assert_eq!(empty_workspaces.json()["items"], json!([]));

    let created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "routes-run-1")],
        Some(&task_body()),
    );
    assert_eq!(created.status, 202);
    let operation_id = created.json()["id"]
        .as_str()
        .expect("operation id")
        .to_owned();
    let run_id = created.json()["run_id"]
        .as_str()
        .expect("run id")
        .to_owned();
    let registry =
        stellwerk_cli::run_registry::RunRegistry::open(&root.0.join("runs")).expect("registry");
    let run_key = stellwerk_cli::run_registry::RunId::parse(&run_id).expect("run key");
    let run_paths = stellwerk_cli::run_registry::RunPaths {
        run_root: root.0.join("run-root"),
        workspace: root.0.join("run-workspace"),
        tmp: root.0.join("run-tmp"),
        socket_dir: root.0.join("run-socket"),
        receipt_store: root.0.join("run-receipts"),
        ledger: root.0.join("run-ledger"),
        log: root.0.join("run-root").join("run.log"),
    };
    std::fs::create_dir_all(&run_paths.run_root).expect("run root");
    std::fs::write(&run_paths.log, b"log output").expect("write run log");
    registry
        .insert_starting(&run_key, "api-task-1", &run_paths, "none")
        .expect("insert run");
    registry
        .mark_terminal(
            &run_key,
            stellwerk_cli::run_registry::RunState::Exited,
            Some(0),
            Some("done"),
        )
        .expect("finish run");
    let operation = send(
        addr,
        "GET",
        &format!("/v1/operations/{operation_id}"),
        op,
        &[],
        None,
    );
    assert_eq!(operation.status, 200);
    assert_eq!(operation.json()["kind"], "run.launch");
    assert_eq!(operation.json()["subject_id"], run_id.as_str());
    assert_eq!(operation.json()["run_id"], run_id.as_str());
    assert!(operation.json()["created_at"].as_i64().unwrap_or(0) > 1_700_000_000);
    assert_eq!(
        send(addr, "GET", "/v1/operations/missing", op, &[], None).json()["detail"],
        "operation was not found"
    );

    let workspaces = send(addr, "GET", "/v1/workspaces", op, &[], None);
    assert_eq!(workspaces.json()["items"][0]["id"], "ws");
    assert_eq!(workspaces.json()["items"][0]["task_count"], 1);
    let workspace = send(addr, "GET", "/v1/workspaces/ws", op, &[], None);
    assert_eq!(workspace.status, 200);
    assert_eq!(workspace.json()["task_count"], 1);
    assert_eq!(
        send(addr, "GET", "/v1/workspaces/missing", op, &[], None).json()["detail"],
        "workspace was not found"
    );
    let tasks = send(addr, "GET", "/v1/workspaces/ws/tasks", op, &[], None);
    assert_eq!(tasks.status, 200);
    assert_eq!(tasks.json()["items"][0]["id"], "api-task-1");
    assert_eq!(
        send(addr, "GET", "/v1/workspaces/missing/tasks", op, &[], None).json()["detail"],
        "workspace was not found"
    );
    let task = send(
        addr,
        "GET",
        "/v1/workspaces/ws/tasks/api-task-1",
        op,
        &[],
        None,
    );
    assert_eq!(task.status, 200);
    assert_eq!(task.json()["status"], "Draft");
    assert_eq!(
        send(
            addr,
            "GET",
            "/v1/workspaces/other/tasks/api-task-1",
            op,
            &[],
            None
        )
        .status,
        404
    );
    assert_eq!(
        send(
            addr,
            "GET",
            "/v1/workspaces/ws/tasks/missing",
            op,
            &[],
            None
        )
        .json()["detail"],
        "task was not found"
    );
    let runs = send(addr, "GET", "/v1/workspaces/ws/runs", op, &[], None);
    assert_eq!(runs.status, 200);
    assert_eq!(
        runs.json()["items"].as_array().map(Vec::len),
        Some(1),
        "{}",
        String::from_utf8_lossy(&runs.body)
    );
    assert_eq!(runs.json()["items"][0]["run_id"], run_id.as_str());
    let run = send(addr, "GET", &format!("/v1/runs/{run_id}"), op, &[], None);
    assert_eq!(run.status, 200);
    assert_eq!(run.json()["state"], "Exited");
    let run_logs = send(
        addr,
        "GET",
        &format!("/v1/runs/{run_id}/logs"),
        op,
        &[],
        None,
    );
    assert_eq!(run_logs.status, 200);
    assert_eq!(run_logs.body, b"log output");
    let run_stream = send(
        addr,
        "GET",
        &format!("/v1/runs/{run_id}/logs/stream"),
        op,
        &[],
        None,
    );
    assert_eq!(run_stream.status, 200);
    assert_eq!(run_stream.header("content-type"), Some("text/event-stream"));
    let run_stream_body = String::from_utf8(run_stream.body).expect("log stream utf8");
    assert_eq!(
        run_stream_body.matches("event: log\n").count(),
        1,
        "{run_stream_body}"
    );
    assert_eq!(
        run_stream_body.matches("event: end\n").count(),
        1,
        "{run_stream_body}"
    );
    assert!(
        run_stream_body.contains("\"chunk\":\"log output\""),
        "{run_stream_body}"
    );
    assert!(
        run_stream_body.contains("\"offset\":10"),
        "{run_stream_body}"
    );
    let drained_stream = send(
        addr,
        "GET",
        &format!("/v1/runs/{run_id}/logs/stream?offset=10"),
        op,
        &[],
        None,
    );
    assert_eq!(drained_stream.status, 200);
    let drained_body = String::from_utf8(drained_stream.body).expect("drained stream utf8");
    assert!(!drained_body.contains("event: log\n"), "{drained_body}");
    assert_eq!(
        drained_body.matches("event: end\n").count(),
        1,
        "{drained_body}"
    );
    assert!(drained_body.contains("\"offset\":10"), "{drained_body}");
    let cancelled = send(
        addr,
        "POST",
        &format!("/v1/runs/{run_id}/cancel"),
        op,
        &[("Idempotency-Key", "cancel-finished-run")],
        Some("{}"),
    );
    assert_eq!(cancelled.status, 200);
    assert_eq!(cancelled.json()["state"], "Exited");
    assert_eq!(
        send(addr, "GET", "/v1/workspaces/missing/runs", op, &[], None).json()["detail"],
        "workspace was not found"
    );

    assert_eq!(
        send(addr, "GET", "/v1/fleet/members", op, &[], None).status,
        200
    );
    assert_eq!(
        send(addr, "GET", "/v1/fleet/members/missing", op, &[], None).json()["detail"],
        "fleet member was not found"
    );
    let bad_enrollment = send(
        addr,
        "POST",
        "/v1/fleet/members",
        op,
        &[("Idempotency-Key", "bad-enrollment")],
        Some("{}"),
    );
    assert_eq!(bad_enrollment.status, 400);
    assert_ne!(bad_enrollment.json()["detail"], "route was not found");

    let job_body = r#"{"job_id":"job-route","id":"job-route","task_id":"api-task-1","payload":"p","max_attempts":2}"#;
    let job = send(
        addr,
        "POST",
        "/v1/fleet/jobs",
        op,
        &[("Idempotency-Key", "route-job")],
        Some(job_body),
    );
    assert_eq!(job.status, 201);
    assert_eq!(job.json()["state"], "queued");
    let mismatch = send(
        addr,
        "POST",
        "/v1/fleet/jobs",
        op,
        &[("Idempotency-Key", "route-job-mismatch")],
        Some(
            r#"{"job_id":"one","id":"two","task_id":"api-task-1","payload":"p","max_attempts":1}"#,
        ),
    );
    assert_eq!(mismatch.status, 422);
    assert_eq!(mismatch.json()["code"], "job_id_conflict");
    assert_eq!(
        send(addr, "GET", "/v1/fleet/jobs/job-route", op, &[], None).status,
        200
    );
    assert_eq!(
        send(addr, "GET", "/v1/fleet/jobs/missing", op, &[], None).status,
        404
    );
    for (query, expected_items) in [
        ("state=queued", 1),
        ("state=leased", 0),
        ("state=acked", 0),
        ("state=dead", 0),
        ("task_id=api-task-1", 1),
        ("task_id=other", 0),
    ] {
        let listed = send(
            addr,
            "GET",
            &format!("/v1/fleet/jobs?{query}"),
            op,
            &[],
            None,
        );
        assert_eq!(listed.status, 200, "{query}");
        assert_eq!(
            listed.json()["items"].as_array().map(Vec::len),
            Some(expected_items),
            "{query}"
        );
    }
    let nack = send(
        addr,
        "POST",
        "/v1/fleet/jobs/job-route/nack",
        op,
        &[("Idempotency-Key", "route-nack")],
        Some(r#"{"owner":"nobody"}"#),
    );
    assert_eq!(nack.status, 409);
    assert_eq!(nack.json()["code"], "lease_lost");

    assert_eq!(send(addr, "GET", "/v1/modules", op, &[], None).status, 200);
    assert_eq!(
        send(addr, "GET", "/v1/modules/missing", op, &[], None).status,
        404
    );
    assert_eq!(
        send(
            addr,
            "GET",
            "/v1/fleet/tasks/missing/approval-route",
            op,
            &[],
            None
        )
        .json()["detail"],
        "approval route was not found"
    );
    let events_missing = send(addr, "GET", "/v1/tasks/missing/events", op, &[], None);
    assert_eq!(events_missing.status, 404);
    assert_eq!(events_missing.json()["detail"], "task was not found");
    assert_eq!(
        send(
            addr,
            "GET",
            "/v1/tasks/api-task-1/events/stream?after_seq=bad",
            op,
            &[],
            None
        )
        .status,
        400
    );
    let run_log = send(addr, "GET", "/v1/runs/bad!/logs", op, &[], None);
    assert_eq!(run_log.status, 404);
    assert_eq!(run_log.json()["detail"], "run was not found");
    let run_stream = send(addr, "GET", "/v1/runs/bad!/logs/stream", op, &[], None);
    assert_eq!(run_stream.status, 404);
    assert_eq!(run_stream.json()["detail"], "run was not found");
    for target in ["/v1/runs/missing/logs", "/v1/runs/missing/logs/stream"] {
        let missing_run = send(addr, "GET", target, op, &[], None);
        assert_eq!(missing_run.status, 404, "{target}");
        assert_eq!(
            missing_run.json()["detail"],
            "run was not found",
            "{target}"
        );
    }

    let second_created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "routes-run-2")],
        Some(&task_body().replace("api-task-1", "api-task-2")),
    );
    assert_eq!(second_created.status, 202);
    let receipts = send(addr, "GET", "/v1/workspaces/ws/receipts", op, &[], None);
    assert_eq!(receipts.status, 200);
    assert_eq!(receipts.json()["items"].as_array().map(Vec::len), Some(2));
    assert_eq!(receipts.json()["next_cursor"], Value::Null);
    let first_receipts = send(
        addr,
        "GET",
        "/v1/workspaces/ws/receipts?limit=1&cursor=0",
        op,
        &[],
        None,
    );
    assert_eq!(first_receipts.status, 200);
    assert_eq!(
        first_receipts.json()["items"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(first_receipts.json()["next_cursor"], "1");
    let second_receipts = send(
        addr,
        "GET",
        "/v1/workspaces/ws/receipts?limit=1&cursor=1",
        op,
        &[],
        None,
    );
    assert_eq!(
        second_receipts.json()["items"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(second_receipts.json()["next_cursor"], Value::Null);
    let past_receipts = send(
        addr,
        "GET",
        "/v1/workspaces/ws/receipts?limit=1&cursor=2",
        op,
        &[],
        None,
    );
    assert_eq!(past_receipts.json()["items"], json!([]));
    assert_eq!(past_receipts.json()["next_cursor"], Value::Null);
    let receipt = send(addr, "GET", "/v1/receipts/api-task-1", op, &[], None);
    assert_eq!(receipt.status, 200);
    assert!(
        receipt.json().is_object(),
        "{}",
        String::from_utf8_lossy(&receipt.body)
    );
    let export = send(addr, "GET", "/v1/receipts/api-task-1/export", op, &[], None);
    assert_ne!(
        export.status,
        404,
        "{}",
        String::from_utf8_lossy(&export.body)
    );
    let verify = send(
        addr,
        "POST",
        "/v1/receipts/verify",
        op,
        &[],
        Some(r#"{"bundle":true}"#),
    );
    assert_ne!(verify.json()["detail"], "route was not found");
    let missing_receipt = send(addr, "GET", "/v1/receipts/missing", op, &[], None);
    assert_eq!(missing_receipt.status, 404);
    assert_eq!(missing_receipt.json()["detail"], "task was not found");
    std::fs::rename(root.0.join("nested"), root.0.join("nested-away"))
        .expect("move database directory");
    let unavailable = send(addr, "GET", "/v1/readyz", None, &[], None);
    assert_eq!(unavailable.status, 503);
    assert_eq!(unavailable.json()["checks"]["storage"], false);
    assert_eq!(unavailable.json()["checks"]["registry"], true);
    let _ = root;
}

#[test]
fn api_queue_approval_storage_and_stream_edges() {
    use stellwerk_cli::api::storage::{self, Reservation};

    let (server, root) = start();
    let addr = server.endpoint();
    let op = Some("operator-token");
    let approver = Some("approver-token");
    let db = root.0.join("nested").join("api.db");

    let created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "edges-run-1")],
        Some(&task_body()),
    );
    assert_eq!(created.status, 202);
    let prepare_store = SqliteStore::open(&db).expect("prepare store");
    let prepare_runtime = tokio::runtime::Runtime::new().expect("prepare runtime");
    prepare_runtime
        .block_on(prepare_store.update_status("api-task-1", TaskStatus::AwaitingHumanValidation))
        .expect("set awaiting human validation");

    let put_route = send(
        addr,
        "PUT",
        "/v1/fleet/tasks/api-task-1/approval-route",
        op,
        &[("Idempotency-Key", "edges-route-put")],
        Some(r#"{"approver_id":"alice"}"#),
    );
    assert_eq!(put_route.status, 200);
    let route_etag = put_route.header("etag").expect("etag").to_owned();
    use sha2::{Digest, Sha256};
    let expected_route_etag = format!(
        "\"{:x}\"",
        Sha256::digest(b"approval-route\napi-task-1\nalice")
    );
    assert_eq!(route_etag, expected_route_etag);
    let route_get = send(
        addr,
        "GET",
        "/v1/fleet/tasks/api-task-1/approval-route",
        op,
        &[],
        None,
    );
    assert_eq!(route_get.header("etag"), Some(expected_route_etag.as_str()));
    assert_eq!(
        send(
            addr,
            "PUT",
            "/v1/fleet/tasks/api-task-1/approval-route",
            op,
            &[("Idempotency-Key", "edges-route-put-2")],
            Some(r#"{"approver_id":"alice"}"#)
        )
        .status,
        428
    );
    assert_eq!(
        send(
            addr,
            "PUT",
            "/v1/fleet/tasks/api-task-1/approval-route",
            op,
            &[
                ("Idempotency-Key", "edges-route-put-wrong"),
                ("If-Match", "\"wrong\"")
            ],
            Some(r#"{"approver_id":"alice"}"#)
        )
        .status,
        412
    );
    assert_eq!(
        send(
            addr,
            "PUT",
            "/v1/fleet/tasks/api-task-1/approval-route",
            op,
            &[
                ("Idempotency-Key", "edges-route-put-3"),
                ("If-Match", &route_etag)
            ],
            Some(r#"{"approver_id":"alice"}"#)
        )
        .status,
        200
    );

    for (index, payload) in [
        r#"{"job_id":"","task_id":"api-task-1","run_id":"r","tool":"echo","risk":"R0"}"#,
        r#"{"job_id":"j","task_id":"api-task-1","run_id":"","tool":"echo","risk":"R0"}"#,
        r#"{"job_id":"j","task_id":"api-task-1","run_id":"r","tool":"","risk":"R0"}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let invalid = send(
            addr,
            "POST",
            "/v1/fleet/approval-requests",
            op,
            &[("Idempotency-Key", &format!("edges-invalid-{index}"))],
            Some(payload),
        );
        assert_eq!(invalid.status, 422, "{payload}");
    }

    let approval_body =
        r#"{"job_id":"job-a","task_id":"api-task-1","run_id":"r-a","tool":"echo","risk":"R0"}"#;
    let first = send(
        addr,
        "POST",
        "/v1/fleet/approval-requests",
        op,
        &[("Idempotency-Key", "edges-approval-1")],
        Some(approval_body),
    );
    assert_eq!(first.status, 202);
    let hash = first.json()["request_hash"]
        .as_str()
        .expect("hash")
        .to_owned();
    let replay = send(
        addr,
        "POST",
        "/v1/fleet/approval-requests",
        op,
        &[("Idempotency-Key", "edges-approval-replay")],
        Some(approval_body),
    );
    assert_eq!(replay.status, 202);
    assert_eq!(replay.json()["request_hash"], hash.as_str());
    let duplicate_hash = send(
        addr,
        "POST",
        "/v1/fleet/approval-requests",
        op,
        &[("Idempotency-Key", "edges-approval-same-hash")],
        Some(
            r#"{"job_id":"job-b","task_id":"api-task-1","run_id":"r-a","tool":"echo","risk":"R0"}"#,
        ),
    );
    assert_eq!(
        duplicate_hash.status,
        409,
        "{}",
        String::from_utf8_lossy(&duplicate_hash.body)
    );

    let denied_body =
        r#"{"job_id":"job-deny","task_id":"api-task-1","run_id":"r-d","tool":"echo","risk":"R2"}"#;
    let denied = send(
        addr,
        "POST",
        "/v1/fleet/approval-requests",
        op,
        &[("Idempotency-Key", "edges-approval-deny")],
        Some(denied_body),
    );
    assert_eq!(denied.status, 202);
    let deny_hash = denied.json()["request_hash"]
        .as_str()
        .expect("hash")
        .to_owned();
    let deny = send(
        addr,
        "POST",
        &format!("/v1/approvals/{deny_hash}/decision"),
        approver,
        &[("Idempotency-Key", "edges-deny")],
        Some(r#"{"decision":"deny"}"#),
    );
    assert_eq!(deny.status, 200);
    assert_eq!(deny.json()["state"], "denied");
    assert_eq!(deny.json()["decision"], "deny");
    let deny_again = send(
        addr,
        "POST",
        &format!("/v1/approvals/{deny_hash}/decision"),
        approver,
        &[("Idempotency-Key", "edges-deny-again")],
        Some(r#"{"decision":"deny"}"#),
    );
    assert_eq!(deny_again.status, 200);
    assert_eq!(deny_again.json()["decision"], "deny");
    let allow_after_deny = send(
        addr,
        "POST",
        &format!("/v1/approvals/{deny_hash}/decision"),
        approver,
        &[("Idempotency-Key", "edges-deny-allow")],
        Some(r#"{"decision":"allow"}"#),
    );
    assert_eq!(allow_after_deny.status, 409);
    let stored_denied = send(
        addr,
        "GET",
        &format!("/v1/approvals/{deny_hash}"),
        op,
        &[],
        None,
    );
    assert_eq!(stored_denied.json()["decision"], "deny");

    let events = send(
        addr,
        "GET",
        "/v1/tasks/api-task-1/events?after_seq=0&limit=1",
        op,
        &[],
        None,
    );
    assert_eq!(events.status, 200);
    assert_eq!(events.json()["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(events.json()["next_seq"], 1);
    assert_eq!(events.json()["has_more"], false);
    assert_eq!(
        send(
            addr,
            "GET",
            "/v1/tasks/api-task-1/events?limit=0",
            op,
            &[],
            None
        )
        .status,
        400
    );

    let deleted = send(
        addr,
        "DELETE",
        "/v1/fleet/tasks/api-task-1/approval-route",
        op,
        &[
            ("Idempotency-Key", "edges-route-delete"),
            ("If-Match", &route_etag),
        ],
        None,
    );
    assert_eq!(deleted.status, 204);
    assert_eq!(
        send(
            addr,
            "GET",
            "/v1/fleet/tasks/api-task-1/approval-route",
            op,
            &[],
            None
        )
        .status,
        404
    );
    assert!(!storage::delete_route(&db, "api-task-1").expect("delete missing"));
    assert!(storage::ping(&db).is_ok());
    assert!(storage::ping(&root.0.join("missing-dir/api.db")).is_err());

    let scratch = root.0.join("storage.db");
    storage::init(&scratch).expect("init");
    let reserved = storage::reserve(&scratch, "key", "fingerprint").expect("reserve");
    assert!(matches!(reserved, Reservation::New));
    assert!(matches!(
        storage::reserve(&scratch, "key", "fingerprint").expect("reserve in progress"),
        Reservation::InProgress
    ));
    storage::release(&scratch, "key").expect("release");
    assert!(matches!(
        storage::reserve(&scratch, "key", "fingerprint").expect("reserve after release"),
        Reservation::New
    ));
    let first = storage::put_fleet_approval(&scratch, "j1", "t1", "alice", "h1")
        .expect("first fleet approval");
    assert_eq!(first.job_id, "j1");
    assert!(storage::put_fleet_approval(&scratch, "j1", "t1", "alice", "h1").is_ok());
    assert!(storage::put_fleet_approval(&scratch, "j1", "t2", "alice", "h1").is_err());
    assert!(storage::put_fleet_approval(&scratch, "j1", "t1", "bob", "h1").is_err());
    assert!(storage::put_fleet_approval(&scratch, "j1", "t1", "alice", "h2").is_err());
    assert!(storage::put_fleet_approval(&scratch, "j2", "t1", "alice", "h1").is_err());
    assert!(storage::get_fleet_approval_by_job(&scratch, "j1")
        .expect("lookup")
        .is_some());
    assert!(storage::get_operation(&scratch, "missing")
        .expect("missing operation")
        .is_none());

    let register = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "edges-run-terminal")],
        Some(&task_body().replace("api-task-1", "api-task-terminal")),
    );
    assert_eq!(register.status, 202);
    let store = SqliteStore::open(&db).expect("store");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(store.update_status("api-task-terminal", TaskStatus::Cancelled))
        .expect("cancel task");
    let terminal_stream = send(
        addr,
        "GET",
        "/v1/tasks/api-task-terminal/events/stream",
        op,
        &[],
        None,
    );
    assert_eq!(terminal_stream.status, 200);
    let body = String::from_utf8(terminal_stream.body).expect("stream utf8");
    assert!(body.contains("event: end"), "{body}");
    assert!(
        body.contains("\"status\":\"Some(\\\"Cancelled\\\")\"") || body.contains("Cancelled"),
        "{body}"
    );
}

#[test]
fn event_stream_waits_before_first_heartbeat() {
    let (server, _root) = start();
    let addr = server.endpoint();
    let op = Some("operator-token");
    let created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "heartbeat-run")],
        Some(&task_body().replace("api-task-1", "api-task-heartbeat")),
    );
    assert_eq!(created.status, 202);

    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect to API");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set header read timeout");
    stream
        .write_all(
            b"GET /v1/tasks/api-task-heartbeat/events/stream?after_seq=999 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer operator-token\r\n\r\n",
        )
        .expect("write stream request");

    let mut received = Vec::new();
    let mut buf = [0u8; 1024];
    let header_end = loop {
        if let Some(pos) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos;
        }
        let read = stream.read(&mut buf).expect("read stream headers");
        assert!(read > 0, "stream closed before sending headers");
        received.extend_from_slice(&buf[..read]);
    };
    assert!(
        received.starts_with(b"HTTP/1.1 200 OK\r\n"),
        "{}",
        String::from_utf8_lossy(&received[..header_end])
    );
    assert!(
        received[..header_end]
            .windows(b"text/event-stream".len())
            .any(|window| window == b"text/event-stream"),
        "{}",
        String::from_utf8_lossy(&received[..header_end])
    );

    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .expect("set heartbeat timeout");
    let mut pending = [0u8; 64];
    match stream.read(&mut pending) {
        Ok(read) => panic!(
            "unexpected early heartbeat ({read} bytes): {}",
            String::from_utf8_lossy(&pending[..read])
        ),
        Err(error) => assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
            "unexpected stream read error: {error}"
        ),
    }
}

#[test]
fn serve_places_control_next_to_database_before_binding() {
    let root = temp_root();
    let db = root.0.join("custom").join("api.db");
    let token = root.0.join("token");
    std::fs::write(&token, b"operator-token\n").expect("write token");
    let error = stellwerk_cli::api::serve(
        "not-an-address".to_owned(),
        Some(db),
        Some(root.0.join("runs")),
        Some(&token),
        Some(root.0.join("inbox")),
        None,
        None,
    )
    .expect_err("invalid bind address must fail before waiting");
    assert!(error.contains("bind API listener"), "{error}");
    assert!(root.0.join("custom").join("control").join("tasks").is_dir());
    let approver_error = stellwerk_cli::api::serve(
        "not-an-address".to_owned(),
        Some(root.0.join("custom").join("api.db")),
        Some(root.0.join("runs")),
        Some(&token),
        Some(root.0.join("inbox")),
        Some("alice".to_owned()),
        Some(&token),
    )
    .expect_err("invalid bind address must fail after approver config");
    assert!(
        approver_error.contains("bind API listener"),
        "explicit approver id and token must be accepted together: {approver_error}"
    );
}

#[test]
fn idempotency_releases_reservation_after_server_error() {
    let (server, _root) = start_with_launcher(Arc::new(FailingLauncher));
    let addr = server.endpoint();
    let body = task_body();
    let first = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        Some("operator-token"),
        &[("Idempotency-Key", "launch-failure")],
        Some(&body),
    );
    assert_eq!(first.status, 500);
    let retry = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        Some("operator-token"),
        &[("Idempotency-Key", "launch-failure")],
        Some(&body),
    );
    assert_eq!(
        retry.status,
        409,
        "a 5xx must release the idempotency reservation so retry executes again: {}",
        String::from_utf8_lossy(&retry.body)
    );
    assert_eq!(
        retry.json()["code"],
        "already_exists",
        "retry must observe the stored task, not a stale in-progress reservation"
    );
}

#[test]
fn fleet_member_lookup_returns_the_requested_member() {
    let (server, root) = start();
    let addr = server.endpoint();
    let db = root.0.join("nested").join("api.db");
    let conn = rusqlite::Connection::open(&db).expect("open api db");
    for (id, identity) in [("member-a", "worker-a"), ("member-b", "worker-b")] {
        conn.execute(
            "INSERT INTO fleet_member
             (id, identity, capabilities, public_key, signature, expires_at_unix, enrolled_at_unix)
             VALUES (?1, ?2, '[]', '00', ?3, 9999999999, 0)",
            rusqlite::params![id, identity, format!("sig-{id}")],
        )
        .expect("insert fleet member");
    }
    drop(conn);
    let member = send(
        addr,
        "GET",
        "/v1/fleet/members/member-b",
        Some("operator-token"),
        &[],
        None,
    );
    assert_eq!(member.status, 200);
    assert_eq!(member.json()["member_id"], "member-b");
    assert_eq!(member.json()["identity"], "worker-b");
}

#[test]
fn event_stream_emits_events_in_sequence_and_honors_cursor() {
    let (server, root) = start();
    let addr = server.endpoint();
    let op = Some("operator-token");
    let task_id = "api-task-stream-events";
    let created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "events-stream-run")],
        Some(&task_body().replace("api-task-1", task_id)),
    );
    assert_eq!(created.status, 202);
    let db = root.0.join("nested").join("api.db");
    let store = SqliteStore::open(&db).expect("store");
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        store
            .append(api_event(
                "events-stream-1",
                "run.call",
                &[("task_id", task_id)],
            ))
            .await
            .expect("append first event");
        store
            .append(api_event(
                "events-stream-2",
                "run.call",
                &[("task_id", task_id)],
            ))
            .await
            .expect("append second event");
        store
            .update_status(task_id, TaskStatus::Cancelled)
            .await
            .expect("cancel task");
    });
    let all = send(
        addr,
        "GET",
        &format!("/v1/tasks/{task_id}/events/stream"),
        op,
        &[],
        None,
    );
    assert_eq!(all.status, 200);
    let all_body = String::from_utf8(all.body).expect("stream utf8");
    assert!(all_body.contains("\"seq\":1"), "{all_body}");
    assert!(all_body.contains("\"seq\":2"), "{all_body}");
    assert!(all_body.contains("events-stream-1"), "{all_body}");
    assert!(all_body.contains("events-stream-2"), "{all_body}");

    let after = send(
        addr,
        "GET",
        &format!("/v1/tasks/{task_id}/events/stream?after_seq=1"),
        op,
        &[],
        None,
    );
    assert_eq!(after.status, 200);
    let after_body = String::from_utf8(after.body).expect("stream utf8");
    assert!(!after_body.contains("events-stream-1"), "{after_body}");
    assert!(after_body.contains("events-stream-2"), "{after_body}");
}

#[test]
fn log_stream_waits_before_first_heartbeat() {
    let (server, root) = start();
    let addr = server.endpoint();
    let op = Some("operator-token");
    let task_id = "api-task-log-heartbeat";
    let created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "log-heartbeat-run")],
        Some(&task_body().replace("api-task-1", task_id)),
    );
    assert_eq!(created.status, 202);
    let run_id = created.json()["run_id"]
        .as_str()
        .expect("run_id")
        .to_owned();
    let registry =
        stellwerk_cli::run_registry::RunRegistry::open(&root.0.join("runs")).expect("registry");
    let run_key = stellwerk_cli::run_registry::RunId::parse(&run_id).expect("run key");
    let paths = stellwerk_cli::run_registry::RunPaths {
        run_root: root.0.join("run-root"),
        workspace: root.0.join("run-workspace"),
        tmp: root.0.join("run-tmp"),
        socket_dir: root.0.join("run-socket"),
        receipt_store: root.0.join("run-receipts"),
        ledger: root.0.join("run-ledger"),
        log: root.0.join("run-root").join("run.log"),
    };
    std::fs::create_dir_all(&paths.run_root).expect("run root");
    registry
        .insert_starting(&run_key, task_id, &paths, "none")
        .expect("insert run");

    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("header timeout");
    stream
        .write_all(
            format!("GET /v1/runs/{run_id}/logs/stream HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer operator-token\r\n\r\n").as_bytes(),
        )
        .expect("write stream request");
    let mut received = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        if received
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .is_some()
        {
            break;
        }
        let read = stream.read(&mut buf).expect("read headers");
        assert!(read > 0, "stream closed before headers");
        received.extend_from_slice(&buf[..read]);
    }
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .expect("heartbeat timeout");
    let mut pending = [0u8; 64];
    match stream.read(&mut pending) {
        Ok(read) => panic!(
            "unexpected early heartbeat ({read} bytes): {}",
            String::from_utf8_lossy(&pending[..read])
        ),
        Err(error) => assert!(
            matches!(
                error.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
            "unexpected read error: {error}"
        ),
    }
}

#[test]
fn receipt_export_maps_bundle_failures_to_conflict() {
    let (server, root) = start();
    let addr = server.endpoint();
    let op = Some("operator-token");
    let task_id = "api-task-export-failure";
    let created = send(
        addr,
        "POST",
        "/v1/workspaces/ws/runs",
        op,
        &[("Idempotency-Key", "export-failure-run")],
        Some(&task_body().replace("api-task-1", task_id)),
    );
    assert_eq!(created.status, 202);
    let db = root.0.join("nested").join("api.db");
    let store = SqliteStore::open(&db).expect("store");
    let manifest = stellwerk_task::runner::PolicyManifest::embedded().expect("embedded policy");
    let checkpoint = api_event(
        &format!("{task_id}-policy-checkpoint"),
        stellwerk_task::runner::POLICY_CHECKPOINT_EVENT,
        &[
            ("task_id", task_id),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &manifest.version.to_string()),
            ("policy_digest", &manifest.digest),
        ],
    );
    let call = api_event(
        &format!("{task_id}-call-00000000"),
        "run.call",
        &[
            ("task_id", task_id),
            ("tool", "read"),
            ("module", "fs"),
            ("status", "succeeded"),
            ("interactive", "false"),
            ("output_sha256", "abc"),
            ("receipt_version", "stellwerk.receipt.v2"),
            ("policy_id", &manifest.policy_id),
            ("policy_version", &manifest.version.to_string()),
            ("policy_digest", &manifest.digest),
            ("rule_id", "r0-allow"),
            ("reason_code", "read_only_local"),
        ],
    );
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime.block_on(async {
        store.append(checkpoint).await.expect("append checkpoint");
        store.append(call).await.expect("append call");
    });
    let export = send(
        addr,
        "GET",
        &format!("/v1/receipts/{task_id}/export"),
        op,
        &[],
        None,
    );
    assert_eq!(
        export.status,
        409,
        "{}",
        String::from_utf8_lossy(&export.body)
    );
    assert_eq!(export.json()["code"], "receipt_not_verified");
    assert!(
        export.json()["detail"]
            .as_str()
            .unwrap_or("")
            .starts_with("VerifyFailed"),
        "{}",
        String::from_utf8_lossy(&export.body)
    );
}

#[test]
fn default_db_path_honors_environment_without_collapsing_empty_values() {
    struct Restore(Vec<(&'static str, Option<std::ffi::OsString>)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            for (key, value) in self.0.drain(..) {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
    let keys = ["STELLWERK_DB", "XDG_STATE_HOME", "HOME"];
    let saved = keys
        .iter()
        .map(|key| (*key, std::env::var_os(key)))
        .collect();
    let _restore = Restore(saved);

    std::env::remove_var("STELLWERK_DB");
    std::env::remove_var("XDG_STATE_HOME");
    std::env::set_var("HOME", "/tmp/sw-home");
    assert_eq!(
        stellwerk_cli::api::default_db_path().expect("home fallback"),
        PathBuf::from("/tmp/sw-home/.local/state/stellwerk/api/api.db")
    );
    std::env::set_var("XDG_STATE_HOME", "/tmp/sw-state");
    assert_eq!(
        stellwerk_cli::api::default_db_path().expect("xdg state"),
        PathBuf::from("/tmp/sw-state/stellwerk/api/api.db")
    );
    std::env::set_var("XDG_STATE_HOME", "");
    assert_eq!(
        stellwerk_cli::api::default_db_path().expect("empty xdg falls back to home"),
        PathBuf::from("/tmp/sw-home/.local/state/stellwerk/api/api.db")
    );
    std::env::set_var("HOME", "");
    assert!(
        stellwerk_cli::api::default_db_path().is_err(),
        "empty HOME and XDG_STATE_HOME must not resolve to a relative path"
    );
    std::env::set_var("STELLWERK_DB", "/tmp/sw-db/tasks.sqlite");
    assert_eq!(
        stellwerk_cli::api::default_db_path().expect("explicit db"),
        PathBuf::from("/tmp/sw-db/tasks.sqlite")
    );
    std::env::set_var("STELLWERK_DB", "");
    assert!(
        stellwerk_cli::api::default_db_path().is_err(),
        "empty STELLWERK_DB must be an error, not a default path"
    );
}
