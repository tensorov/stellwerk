//! N2-00h1: `HostModel` - address, token, and socket in one place.
//!
//! Tests have two properties that exist for the entry point: missing
//! configuration is a separate state, not a default, and the token does not leave the proxy - neither in
//! `Debug`, nor in refusal. The last test runs the entire chain: local HTTP server,
//! real `model.sock`End-to-end response review.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream as NetStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use stellwerk_cli::host_model::{HostModel, HostModelError, ModelConfig};
use stellwerk_task::m5::model_transport::Served;
use stellwerk_task::m5::secrets::SecretError;

const TOKEN_VALUE: &str = "sk-neuraldeep-canary-0001";

/// Test catalog: name includes pid and tag to avoid splitting sockets and tokens.
fn scratch(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "stellwerk-host-model-{tag}-{}-{nanos}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("test directory");
    dir
}

fn write_token(dir: &Path) -> PathBuf {
    let path = dir.join("neuraldeep.token");
    std::fs::write(&path, format!("{TOKEN_VALUE}\n")).expect("token file");
    path
}

/// One proxy socket hop: request `turn`Answer — all frames up to `done`.
fn exchange(socket: &Path, text: &str) -> Vec<serde_json::Value> {
    let stream = UnixStream::connect(socket).expect("connection to the proxy");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read limit");
    let mut stream = stream;
    let wire = format!(
        "{}\n",
        serde_json::json!({
            "kind": "turn",
            "tools": [],
            "messages": [{ "role": "user", "text": text }],
        })
    );
    stream
        .write_all(wire.as_bytes())
        .expect("The request is recorded.");
    stream.flush().expect("The request has been sent.");
    let mut frames: Vec<serde_json::Value> = Vec::new();
    for line in BufReader::new(stream).lines() {
        let line = line.expect("Frame line.");
        frames.push(serde_json::from_str(&line).expect("Frame — JSON."));
        if frames
            .last()
            .and_then(|frame| frame.get("kind"))
            .and_then(serde_json::Value::as_str)
            == Some("done")
        {
            break;
        }
    }
    frames
}

/// Server responds with one body: checks the probe, not the service.
fn serve_json(body: &str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Local port.");
    let port = listener.local_addr().expect("Address.").port();
    let body = body.to_owned();
    let worker = std::thread::spawn(move || {
        let mut stream = accept_within(&listener);
        let mut request = String::new();
        let mut chunk = [0u8; 1024];
        let read = stream.read(&mut chunk).expect("Request read.");
        request.push_str(&String::from_utf8_lossy(&chunk[..read]));
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .expect("Response recorded.");
        stream.flush().expect("Response sent.");
        request
    });
    (format!("http://127.0.0.1:{port}/v1"), worker)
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

/// P. 1: Empty setup — refusal with field name. No address is substituted silently:
/// Otherwise, the first live move would have gone somewhere after the plan was approved by a person.
#[test]
fn a_missing_setting_is_an_explicit_unconfigured_state_not_a_default() {
    let dir = scratch("unconfigured");
    let model = ModelConfig::with_token_path("https://api.neuraldeep.ru/v1", "", write_token(&dir));
    match model {
        Err(HostModelError::Unconfigured { field }) => assert_eq!(field, "model_id"),
        other => panic!("Expected refusal based on model_id, received. {other:?}"),
    }
    let blank = ModelConfig::with_token_path("", "qwen3.6-unlim-xl-noreason", write_token(&dir));
    match blank {
        Err(HostModelError::Unconfigured { field }) => assert_eq!(field, "base_url"),
        other => panic!("Expected refusal based on base_url, received. {other:?}"),
    }
}

/// P. 2: token file under visible root — denial on read, values in text are not present.
#[test]
fn a_token_file_inside_a_visible_root_is_refused() {
    let dir = scratch("inside");
    let token = write_token(&dir);
    let config = ModelConfig::with_token_path(
        "https://api.neuraldeep.ru/v1",
        "qwen3.6-unlim-xl-noreason",
        token,
    )
    .expect("Configuration is complete.");
    let refused = HostModel::prepare(config, &dir, std::slice::from_ref(&dir))
        .expect_err("Token root sandbox — refusal.");
    assert!(
        matches!(
            refused,
            HostModelError::Secret(SecretError::ConfigInsideSandbox { .. })
        ),
        "{refused:?}"
    );
    assert!(!format!("{refused:?}").contains(TOKEN_VALUE));
}

/// P. 3: `Debug` Compiled model does not print token. Checked exactly compiled object:
/// Derived `Debug` In nested types, the only place where the value could have bubbled up.
#[test]
fn the_debug_of_a_prepared_model_carries_no_token() {
    let dir = scratch("debug");
    let token = write_token(&dir);
    let config = ModelConfig::with_token_path(
        "https://api.neuraldeep.ru/v1",
        "qwen3.6-unlim-xl-noreason",
        token,
    )
    .expect("Configuration is complete.");
    let model = HostModel::prepare(config, &dir, &[]).expect("Model compiled.");
    let printed = format!("{model:?}");
    assert!(!printed.contains(TOKEN_VALUE), "Token in Debug: {printed}");
}

/// Socket is located in the working directory and disappears along with the model. The remaining socket survived the agent and would have confused the next run.
/// It would have survived the agent and would have confused the next run.
#[test]
fn the_socket_lives_in_the_scratch_directory_and_disappears_on_drop() {
    let dir = scratch("socket");
    let token = write_token(&dir);
    let config = ModelConfig::with_token_path(
        "https://api.neuraldeep.ru/v1",
        "qwen3.6-unlim-xl-noreason",
        token,
    )
    .expect("Configuration is complete.");
    let model = HostModel::prepare(config, &dir, &[]).expect("Model compiled.");
    let socket = model.socket().to_path_buf();
    assert_eq!(socket, dir.join("model.sock"));
    assert!(socket.exists(), "Socket created during compilation.");
    drop(model);
    assert!(!socket.exists(), "Socket removed together with the model.");
}

/// The entire chain is complete. The request comes in, goes out as chat/completions, and the answer is parsed in a frame, adding a proxy. `model.sock`The request comes in, goes out as chat/completions, and the answer is parsed in a frame, adding a proxy.
/// The answer is parsed in a frame, adding a proxy. `text`, `done` The proxy handles exactly one connection, so the start of the run is forever in a separate thread: otherwise, no one would have done it.
#[test]
fn one_turn_goes_through_the_proxy_and_the_proxy_adds_done() {
    let dir = scratch("turn");
    let token = write_token(&dir);
    let (base, worker) = serve_json(r#"{"choices":[{"message":{"content":"plan ready"}}]}"#);
    let config = ModelConfig::with_token_path(&base, "qwen3.6-unlim-xl-noreason", token)
        .expect("Configuration is complete.");
    let model = HostModel::prepare(config, &dir, &[]).expect("Model compiled.");

    // The proxy handles exactly one connection, so the start of the run is forever in a separate thread: otherwise, no one would have done it.
    // The proxy handles exactly one connection, so the start of the run is forever in a separate thread: otherwise, no one would have done it. `exchange` The proxy handles exactly one connection, so the start of the run is forever in a separate thread: otherwise, no one would have done it. `accept`The proxy handles exactly one connection, so the start of the run is forever in a separate thread: otherwise, no one would have done it.
    let frames = std::thread::scope(|scope| {
        let served = scope.spawn(|| model.serve_once().expect("service completed"));
        let frames = exchange(model.socket(), "make a plan");
        assert_eq!(served.join().expect("Stream"), Served::Turn);
        frames
    });
    let request = worker.join().expect("server finished");

    assert!(
        request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(request.contains("authorization: Bearer "), "{request}");
    assert!(
        request.contains(r#""model":"qwen3.6-unlim-xl-noreason""#),
        "in the body, the id of the model: {request}"
    );
    assert_eq!(frames[0]["kind"], "text");
    assert_eq!(frames[0]["text"], "plan ready");
    assert_eq!(frames[1]["kind"], "done");
    assert_eq!(frames[1]["reason"], "stop");
}
