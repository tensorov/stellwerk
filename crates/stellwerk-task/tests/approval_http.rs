//! Packet C-02: HMAC-authenticated approval HTTP endpoint.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use stellwerk_core::contract::{DataClass, RiskClass, TaskLimits, TaskSpec, TaskStatus};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{EventStore, SqliteStore, TaskStore};
use stellwerk_task::approval::{park, request};
use stellwerk_task::approval_http::{bind, serve, sign_body};

const TOKEN: &[u8] = b"test-approval-token";

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellwerk-packet-c02-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spec(id: &str) -> TaskSpec {
    TaskSpec {
        id: id.to_owned(),
        goal: "approval http".to_owned(),
        workspace_ref: "ws".to_owned(),
        model_ref: "m".to_owned(),
        packet: "C-02".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 2,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "test".to_owned(),
    }
}

async fn setup(tag: &str) -> (Arc<SqliteStore>, String, u16) {
    let store = Arc::new(SqliteStore::open(Path::new(":memory:")).unwrap());
    store.create(spec("t-http")).await.unwrap();
    store
        .update_status("t-http", TaskStatus::AwaitingHumanValidation)
        .await
        .unwrap();
    let inbox = scratch(tag);
    let hash = park(
        &request(
            "run-http",
            "t-http",
            "shell",
            ToolRisk::Classified(RiskClass::R3),
        ),
        &inbox,
    )
    .unwrap();
    let listener = bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    let server_store = Arc::clone(&store);
    std::thread::spawn(move || {
        let _ = serve(listener, server_store, inbox, TOKEN.to_vec(), 8);
    });
    (store, hash, port)
}

fn post(port: u16, body: &[u8], sig: Option<&str>) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut head = format!(
        "POST /approve HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(sig) = sig {
        head.push_str(&format!("x-stellwerk-signature: {sig}\r\n"));
    }
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(body).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn status_of(response: &str) -> u16 {
    response.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn assert_no_token(response: &str) {
    assert!(
        !response.contains(std::str::from_utf8(TOKEN).unwrap()),
        "token leaked: {response}"
    );
}

async fn task_status(store: &SqliteStore) -> Option<TaskStatus> {
    store.status_of("t-http").await.unwrap()
}

async fn resolved_events(store: &SqliteStore, task: &str, run: &str) -> usize {
    store
        .list_by_task(task)
        .await
        .unwrap()
        .into_iter()
        .filter(|event| event.id == format!("approval-resolved:{run}"))
        .count()
}

#[tokio::test]
async fn valid_signature_returns_200_and_human_validated() {
    let (store, hash, port) = setup("a").await;
    let body = serde_json::to_vec(&json!({"request": hash, "decision": "allow"})).unwrap();
    let sig = sign_body(TOKEN, &body);
    let response = post(port, &body, Some(&sig));
    assert_eq!(status_of(&response), 200);
    assert_eq!(task_status(&store).await, Some(TaskStatus::HumanValidated));
    assert_eq!(resolved_events(&store, "t-http", "run-http").await, 1);
    assert_no_token(&response);
}

#[tokio::test]
async fn missing_or_wrong_signature_is_401_and_changes_nothing() {
    let (store, hash, port) = setup("b").await;
    let body = serde_json::to_vec(&json!({"request": hash, "decision": "allow"})).unwrap();
    let wrong = "0".repeat(64);
    let missing = post(port, &body, None);
    let bad = post(port, &body, Some(&wrong));
    assert_eq!(status_of(&missing), 401);
    assert_eq!(status_of(&bad), 401);
    assert_eq!(
        task_status(&store).await,
        Some(TaskStatus::AwaitingHumanValidation)
    );
    assert_eq!(resolved_events(&store, "t-http", "run-http").await, 0);
}

#[tokio::test]
async fn conflicting_decision_is_409_and_changes_nothing() {
    let (store, hash, port) = setup("c").await;
    let allow_body = serde_json::to_vec(&json!({"request": hash, "decision": "allow"})).unwrap();
    let allow_sig = sign_body(TOKEN, &allow_body);
    let response = post(port, &allow_body, Some(&allow_sig));
    assert_eq!(status_of(&response), 200);
    let deny_body = serde_json::to_vec(&json!({"request": hash, "decision": "deny"})).unwrap();
    let deny_sig = sign_body(TOKEN, &deny_body);
    let conflict = post(port, &deny_body, Some(&deny_sig));
    assert_eq!(status_of(&conflict), 409);
    assert_eq!(task_status(&store).await, Some(TaskStatus::HumanValidated));
    assert_eq!(resolved_events(&store, "t-http", "run-http").await, 1);
}

#[tokio::test]
async fn malformed_body_is_400_and_changes_nothing() {
    let (store, _hash, port) = setup("d").await;
    let body = b"not json";
    let sig = sign_body(TOKEN, body);
    let response = post(port, body, Some(&sig));
    assert_eq!(status_of(&response), 400);
    assert_eq!(
        task_status(&store).await,
        Some(TaskStatus::AwaitingHumanValidation)
    );
    assert_eq!(resolved_events(&store, "t-http", "run-http").await, 0);
}

#[test]
fn listener_binds_loopback_only() {
    let listener = bind().unwrap();
    let addr = listener.local_addr().unwrap();
    assert_eq!(addr.ip().to_string(), "127.0.0.1");
}

#[tokio::test]
async fn identical_repeat_is_200_and_appends_one_event() {
    let (store, hash, port) = setup("f").await;
    let body = serde_json::to_vec(&json!({"request": hash, "decision": "allow"})).unwrap();
    let sig = sign_body(TOKEN, &body);
    let first = post(port, &body, Some(&sig));
    let second = post(port, &body, Some(&sig));
    assert_eq!(status_of(&first), 200);
    assert_eq!(status_of(&second), 200);
    assert_eq!(task_status(&store).await, Some(TaskStatus::HumanValidated));
    assert_eq!(resolved_events(&store, "t-http", "run-http").await, 1);
    assert_no_token(&first);
    assert_no_token(&second);
}
