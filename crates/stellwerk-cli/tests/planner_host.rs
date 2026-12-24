//! N2-00h2a: The planner's step over our transport.
//!
//! The TUI checks exactly what it sees: the plan text, service rejection, and emptiness where the plan is supposed to be —
//! and two consecutive questions on the same terminal work (the TUI's repeated answer button).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream as NetStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use stellwerk_cli::host_model::ModelConfig;
use stellwerk_cli::planner_host::{PlannerError, PlannerHost};

const TOKEN_VALUE: &str = "sk-neuraldeep-canary-0001";

fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "stellwerk-planner-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("test directory");
    std::fs::write(dir.join("neuraldeep.token"), format!("{TOKEN_VALUE}\n")).expect("token file");
    dir
}

/// The ready planner and "service" that returns answers in sequence: this checks and
/// repeats the step, and denies, without raising the second server.
fn planner(
    tag: &str,
    replies: Vec<(u16, String)>,
) -> (PlannerHost, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Local port.");
    let port = listener.local_addr().expect("Address.").port();
    let worker = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, body) in replies {
            let mut stream = accept_within(&listener);
            let mut chunk = [0u8; 2048];
            let read = stream.read(&mut chunk).expect("Request read.");
            requests.push(String::from_utf8_lossy(&chunk[..read]).into_owned());
            let reason = if status == 200 { "OK" } else { "ERR" };
            let response = format!(
                "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            stream
                .write_all(response.as_bytes())
                .expect("Response recorded.");
            stream.flush().expect("Response sent.");
        }
        requests
    });
    let dir = scratch(tag);
    let config = ModelConfig::with_token_path(
        &format!("http://127.0.0.1:{port}/v1"),
        "qwen3.6-unlim-xl-noreason",
        dir.join("neuraldeep.token"),
    )
    .expect("Configuration is complete.");
    let model = PlannerHost::prepare(config, &dir, &[]).expect("The scheduler is assembled.");
    (model, worker)
}

fn accept_within(listener: &TcpListener) -> NetStream {
    listener.set_nonblocking(true).expect("Non-blocking.");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => return stream,
            Err(why) if why.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "The process did not start within 5 seconds."
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(why) => panic!("Connection: {why}"),
        }
    }
}

fn choice(content: &str) -> String {
    serde_json::json!({ "choices": [{ "message": { "content": content } }] }).to_string()
}

/// P. 1: The plan returns text, the request goes to chat/completions as chat/completions.
#[test]
fn one_turn_returns_the_model_text() {
    let (planner, worker) = planner("text", vec![(200, choice("plan ready"))]);
    let text = planner
        .ask("Goal: add a test")
        .expect("The process was successful.");
    let requests = worker.join().expect("The service ended.");
    assert_eq!(text, "plan ready");
    assert!(
        requests[0].starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
        "{}",
        requests[0]
    );
    assert!(
        requests[0].contains("Goal: add a test"),
        "The prompt reached the service: {}",
        requests[0]
    );
}

/// Two hops on one socket. The proxy handles one connection per call, and if the second question doesn't raise it again, the TUI's repeat button does nothing.
/// P. 3: The service's rejection code is not an empty plan.
#[test]
fn two_turns_share_one_socket() {
    let (planner, worker) = planner(
        "twice",
        vec![(200, choice("First")), (200, choice("Second"))],
    );
    assert_eq!(planner.ask("First").expect("First step"), "First");
    assert_eq!(planner.ask("Two").expect("Second step"), "Second");
    worker.join().expect("The service ended.");
}

/// P. 4: Empty.
#[test]
fn a_failed_status_is_a_refusal_not_an_empty_plan() {
    let (planner, worker) = planner(
        "status",
        vec![(500, r#"{"error":"upstream exploded"}"#.to_owned())],
    );
    let refused = planner.ask("goal").expect_err("500 — refusal");
    worker.join().expect("The service ended.");
    assert!(
        matches!(refused, PlannerError::Refused { .. }),
        "{refused:?}"
    );
    assert!(
        format!("{refused}").contains("500"),
        "The code is visible. {refused}"
    );
}

/// Rejects backend — a hop without frames is indistinguishable from "service not responding", and the planner receives a rejection, not an empty plan for human approval. `content` P. 5: The service returned a token in the error body — there's no value in the rejection.
/// P. 7: The tools of the planner do not go to the service: there's no key in the HTTP body.
#[test]
fn an_empty_message_is_refused_rather_than_becoming_an_empty_plan() {
    let (planner, worker) = planner("empty", vec![(200, choice(""))]);
    let refused = planner.ask("goal").expect_err("An empty response.");
    worker.join().expect("The service ended.");
    assert!(
        matches!(refused, PlannerError::Refused { .. }),
        "{refused:?}"
    );
    assert!(!format!("{refused}").contains("empty plan"));
}

/// P. 6 (reserve): A missing socket — a rejection channel, not a panic and not an empty plan.
#[test]
fn the_token_never_appears_in_the_refusal() {
    let echo = format!(r#"{{"error":"invalid key {TOKEN_VALUE}"}}"#);
    let (planner, worker) = planner("token", vec![(401, echo)]);
    let refused = planner.ask("goal").expect_err("401 — refusal.");
    let text = format!("{refused}");
    worker.join().expect("The service ended.");
    assert!(text.contains("401"), "The code is visible. {text}");
    assert!(!text.contains(TOKEN_VALUE), "Token in the refusal. {text}");
}

/// P. 8: The tools of the planner do not go to the service: there's no key in the HTTP body. `tools`.
#[test]
fn the_planner_does_not_forward_tools_to_the_service() {
    let (planner, worker) = planner("notools", vec![(200, choice("Plan without tools."))]);
    let text = planner.ask("goal").expect("The process was successful.");
    let requests = worker.join().expect("The service ended.");
    assert_eq!(text, "Plan without tools.");
    assert!(
        !requests[0].contains("\"tools\""),
        "Body carries tools. {}",
        requests[0]
    );
}

/// P. 9: A missing socket — a rejection channel, not a panic and not an empty plan.
#[test]
fn a_missing_socket_is_a_channel_error() {
    let dir = scratch("nosock");
    let config = ModelConfig::with_token_path(
        "http://127.0.0.1:1/v1",
        "qwen3.6-unlim-xl-noreason",
        dir.join("neuraldeep.token"),
    )
    .expect("Configuration is complete.");
    let model = PlannerHost::prepare(config, &dir, &[]).expect("The scheduler is assembled.");
    std::fs::remove_file(model.socket()).expect("Socket removed.");
    let refused = model.ask("goal").expect_err("No socket.");
    assert!(matches!(refused, PlannerError::Channel(_)), "{refused:?}");
}
