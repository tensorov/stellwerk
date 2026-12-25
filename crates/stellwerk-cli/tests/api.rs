use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use stellwerk_cli::api::{ApiConfig, ApiServer, ApproverConfig, DetachedRunLauncher, RunLauncher};
use stellwerk_core::contract::TaskStatus;
use stellwerk_store::{SqliteStore, TaskStore};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct FakeLauncher;
impl RunLauncher for FakeLauncher {
    fn launch(&self, _task_file: &std::path::Path) -> Result<String, String> {
        Ok(format!(
            "r-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ))
    }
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
