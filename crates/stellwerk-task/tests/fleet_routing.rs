//! E-05: one-approver fleet Ask routing, missing approver state, per-job denial,
//! and idempotent hashes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use stellwerk_core::contract::{DataClass, RiskClass, TaskLimits, TaskSpec, TaskStatus};
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_store::{EventStore, SqliteStore, TaskStore};
use stellwerk_task::approval::{ApprovalState, Decision};
use stellwerk_task::approval_http::{bind, serve, sign_body};
use stellwerk_task::queue::QueueJob;
use stellwerk_task::queue::QueueState;
use stellwerk_task::routing::{Approver, FleetApprovalRouter, RouteOutcome, RoutingError};

fn scratch(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellwerk-fleet-routing-{tag}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn spec(id: &str) -> TaskSpec {
    TaskSpec {
        id: id.to_owned(),
        goal: "fleet approval routing".to_owned(),
        workspace_ref: "ws".to_owned(),
        model_ref: "m".to_owned(),
        packet: "E-05".to_owned(),
        limits: TaskLimits {
            max_files: 3,
            max_diff_lines: 200,
            timeout_seconds: 900,
            max_retries: 2,
            context_budget_tokens: 40_000,
            data_class: DataClass::Internal,
        },
        evidence_policy: "cargo test -p stellwerk-task --test fleet_routing".to_owned(),
    }
}

fn job(id: &str, task: &str) -> QueueJob {
    QueueJob {
        id: id.to_owned(),
        task_id: task.to_owned(),
        payload: "{}".to_owned(),
        state: QueueState::Leased,
        owner: Some("worker".to_owned()),
        lease_expires_at: Some(200),
        attempts: 1,
        max_attempts: 3,
    }
}

async fn setup(tag: &str) -> (Arc<SqliteStore>, FleetApprovalRouter, Approver, Approver) {
    let store = Arc::new(SqliteStore::open(Path::new(":memory:")).expect("store"));
    for task in ["task-1", "task-2"] {
        store.create(spec(task)).await.expect("create");
        store
            .update_status(task, TaskStatus::AwaitingHumanValidation)
            .await
            .expect("awaiting");
    }
    let dir = scratch(tag);
    let a1 = Approver::new("approver-1", dir.join("inbox-1"), b"token-1".to_vec()).expect("a1");
    let a2 = Approver::new("approver-2", dir.join("inbox-2"), b"token-2".to_vec()).expect("a2");
    let mut router = FleetApprovalRouter::new(Arc::clone(&store));
    router.bind_approver("task-1", a1.clone()).expect("bind 1");
    router.bind_approver("task-2", a2.clone()).expect("bind 2");
    (store, router, a1, a2)
}

#[tokio::test]
async fn each_job_routes_to_exactly_one_approver_and_hash_is_idempotent() {
    let (_store, router, a1, a2) = setup("one").await;
    let ask = job("job-1", "task-1");
    let risk = ToolRisk::Classified(RiskClass::R3);
    let first = router.route_ask(&ask, "shell", risk).await.expect("route");
    let second = router
        .route_ask(&ask, "shell", risk)
        .await
        .expect("repeat route");
    assert_eq!(
        first, second,
        "duplicate route repeats the same request hash"
    );
    let RouteOutcome::Routed {
        approver_id,
        request_hash,
    } = first
    else {
        panic!("expected routed");
    };
    assert_eq!(approver_id, a1.id());
    assert_eq!(request_hash.len(), 64);
    assert_eq!(std::fs::read_dir(a1.inbox()).expect("inbox 1").count(), 1);
    assert!(!a2.inbox().exists(), "one approver, no broadcast");
    assert_eq!(
        router.approver_for("task-1").map(Approver::id),
        Some("approver-1")
    );
    assert_eq!(
        router.approver_for("task-2").map(Approver::id),
        Some("approver-2")
    );
}

#[tokio::test]
async fn missing_approver_is_pending_unclassified_and_parks_nothing() {
    let store = Arc::new(SqliteStore::open(Path::new(":memory:")).expect("store"));
    store.create(spec("task-missing")).await.expect("create");
    store
        .update_status("task-missing", TaskStatus::AwaitingHumanValidation)
        .await
        .expect("awaiting");
    let router = FleetApprovalRouter::new(Arc::clone(&store));
    let outcome = router
        .route_ask(
            &job("job-missing", "task-missing"),
            "shell",
            ToolRisk::Classified(RiskClass::R3),
        )
        .await
        .expect("missing approver is explicit outcome");
    assert_eq!(
        outcome,
        RouteOutcome::PendingUnclassified {
            job_id: "job-missing".to_owned(),
            reason: "missing_approver".to_owned(),
        }
    );
    assert_eq!(
        store.status_of("task-missing").await.expect("status"),
        Some(TaskStatus::AwaitingHumanValidation),
        "missing approver must not allow or resolve the task"
    );
}

#[tokio::test]
async fn deny_fails_only_the_target_job_and_duplicate_resolution_is_idempotent() {
    let (store, router, a1, a2) = setup("deny").await;
    let risk = ToolRisk::Classified(RiskClass::R3);
    let ask1 = job("job-1", "task-1");
    let ask2 = job("job-2", "task-2");
    let RouteOutcome::Routed {
        request_hash: hash1,
        ..
    } = router
        .route_ask(&ask1, "shell", risk)
        .await
        .expect("route 1")
    else {
        panic!("job 1 routed");
    };
    let RouteOutcome::Routed {
        request_hash: hash2,
        ..
    } = router
        .route_ask(&ask2, "shell", risk)
        .await
        .expect("route 2")
    else {
        panic!("job 2 routed");
    };
    assert_ne!(
        hash1, hash2,
        "different jobs/tasks do not share an approval"
    );

    assert!(matches!(
        router
            .resolve_authenticated("job-1", &hash1, Decision::Deny, b"wrong")
            .await,
        Err(RoutingError::Unauthenticated(_))
    ));
    assert!(matches!(
        router
            .resolve_authenticated("job-1", &hash2, Decision::Deny, a1.token())
            .await,
        Err(RoutingError::HashMismatch(_))
    ));
    assert_eq!(
        store.status_of("task-1").await.expect("status"),
        Some(TaskStatus::AwaitingHumanValidation),
        "wrong hash/token changes nothing"
    );

    let denied = router
        .resolve_authenticated("job-1", &hash1, Decision::Deny, a1.token())
        .await
        .expect("deny");
    assert_eq!(denied.state, ApprovalState::Denied);
    assert_eq!(
        store.status_of("task-1").await.expect("status"),
        Some(TaskStatus::Failed)
    );
    assert_eq!(
        store.status_of("task-2").await.expect("status"),
        Some(TaskStatus::AwaitingHumanValidation),
        "deny fails only its target job"
    );

    let duplicate = router
        .resolve_authenticated("job-1", &hash1, Decision::Deny, a1.token())
        .await
        .expect("duplicate identical resolve is idempotent");
    assert_eq!(duplicate, denied);
    let events = store
        .list_by_task("task-1")
        .await
        .expect("events")
        .into_iter()
        .filter(|event| event.id == format!("approval-resolved:fleet-{}", &hash1[..32]))
        .count();
    // The event id uses the router's deterministic run id, not the hash; count
    // approval resolution events for this task instead of sharing across jobs.
    let resolution_events = store
        .list_by_task("task-1")
        .await
        .expect("events")
        .into_iter()
        .filter(|event| event.event_type == stellwerk_task::approval::RESOLVED_EVENT)
        .count();
    assert_eq!(
        resolution_events, 1,
        "duplicate hash appends one event (hash id {events})"
    );
    assert_eq!(
        store.status_of("task-2").await.expect("status"),
        Some(TaskStatus::AwaitingHumanValidation)
    );
    assert!(
        a2.inbox().exists(),
        "approver 2 received its own request only"
    );
}

#[test]
fn wrong_request_hash_over_http_is_409() {
    let dir = scratch("http");
    let store = Arc::new(SqliteStore::open(Path::new(":memory:")).expect("store"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        store.create(spec("task-http")).await.expect("create");
        store
            .update_status("task-http", TaskStatus::AwaitingHumanValidation)
            .await
            .expect("awaiting");
    });
    let approver = Approver::new("approver-http", dir.join("inbox"), b"token-http".to_vec())
        .expect("approver");
    let mut router = FleetApprovalRouter::new(Arc::clone(&store));
    router
        .bind_approver("task-http", approver.clone())
        .expect("bind");
    let job = job("job-http", "task-http");
    let routed = runtime.block_on(async {
        router
            .route_ask(&job, "shell", ToolRisk::Classified(RiskClass::R3))
            .await
            .expect("route")
    });
    assert!(matches!(routed, RouteOutcome::Routed { .. }));
    let listener = bind().expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        serve(
            listener,
            store,
            approver.inbox().to_owned(),
            approver.token().to_vec(),
            1,
        )
    });
    let body =
        serde_json::to_vec(&json!({"request": "f".repeat(64), "decision": "allow"})).expect("json");
    let sig = sign_body(b"token-http", &body);
    let response = {
        use std::io::{Read, Write};
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        let head = format!(
            "POST /approve HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\nx-stellwerk-signature: {sig}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).expect("head");
        stream.write_all(&body).expect("body");
        let mut response = String::new();
        stream.read_to_string(&mut response).expect("response");
        response
    };
    assert_eq!(
        response.split_whitespace().nth(1),
        Some("409"),
        "wrong hash is conflict: {response}"
    );
    server.join().expect("server").expect("serve");
}
