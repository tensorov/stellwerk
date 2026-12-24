//! B-03: offline-connection of real `pi/stellwerk_transport.ts` without binary Pi.
//!
//! Test raises a fake loopback HTTP endpoint model, returns its host.
//! `HttpBackend`/`TokenProxy` Starts the extension via `node`, replacing only the packages
//! `@earendil-works/pi-*`. The transport is real, not Rust-mock protocol.
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;

use serde_json::Value;
use stellwerk_task::m5::model_backend::HttpBackend;
use stellwerk_task::m5::model_transport::{ModelProxy, Served};
use stellwerk_task::m5::secrets::{Token, TokenProxy};

const TOKEN: &str = "sk-test-not-a-real-token";
const PI_AI_PACKAGE: &str =
    r#"{"name":"@earendil-works/pi-ai","version":"0.0.0","type":"module","main":"index.js"}"#;
const PI_CODING_PACKAGE: &str = r#"{"name":"@earendil-works/pi-coding-agent","version":"0.0.0","type":"module","main":"index.js"}"#;
const PI_AI_SHIM: &str = r#"export const Type = {Object: (properties) => ({ type: "object", properties, additionalProperties: false }),String: (options = {}) => ({ type: "string", ...options }),Array: (items) => ({ type: "array", items })};
export function getCurrentSystemPrompt() { return globalThis.__stellwerkSystemPrompt ?? ""; }
export function getCurrentTools() { return globalThis.__stellwerkTools ?? []; }
export function createAssistantMessageEventStream() {
  const queue = [], waiters = []; let ended = false;
  return {
    push(event) { if (waiters.length) waiters.shift()({ value: event, done: false }); else queue.push(event); },
    end() { ended = true; while (waiters.length) waiters.shift()({ value: undefined, done: true }); },
    [Symbol.asyncIterator]() { return { next() {
      if (queue.length) return Promise.resolve({ value: queue.shift(), done: false });
      if (ended) return Promise.resolve({ value: undefined, done: true });
      return new Promise((resolve) => waiters.push(resolve));
    } }; },
  };
}
"#;
const PI_CODING_SHIM: &str = "export function defineTool(tool) { return tool; }\n";
const HARNESS: &str = r#"import stellwerk from "./stellwerk_transport.ts";
const registry = { provider: null, tools: [], handlers: {} };
const pi = { registerProvider(name, config) { registry.provider = { name, config }; }, registerTool(tool) { registry.tools.push(tool); }, on(event, handler) { registry.handlers[event] = handler; } };
stellwerk(pi);
globalThis.__stellwerkTools = registry.tools;
globalThis.__stellwerkSystemPrompt = "";
const { name, config } = registry.provider;
const stream = config.streamSimple(
  { api: config.api, provider: name, id: config.models[0].id },
  { messages: [{ role: "user", content: [{ type: "text", text: "ping" }] }] },
);
const events = [];
for await (const event of stream) events.push(event);
const done = events.find((event) => event.type === "done");
const failed = events.find((event) => event.type === "error");
const text = events.filter((event) => event.type === "text_end").map((event) => event.content).join("");
process.stdout.write(JSON.stringify({ provider: name, tools: registry.tools.map((tool) => tool.name), text, stopReason: done ? done.reason : null, error: failed ? failed.error.errorMessage : null }));
"#;

static SEQ: AtomicUsize = AtomicUsize::new(0);

struct Seen {
    method: String,
    path: String,
    authorization: String,
}

fn scratch(name: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("sw-b03-{name}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("scratch directory");
    root
}

fn serve_model() -> (String, JoinHandle<Seen>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake model");
    let port = listener.local_addr().expect("fake model address").port();
    let base = format!("http://127.0.0.1:{port}/v1");
    let worker = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept fake model");
        answer(stream)
    });
    (base, worker)
}

fn answer(stream: TcpStream) -> Seen {
    let mut reader = BufReader::new(stream.try_clone().expect("clone fake model"));
    let mut request = String::new();
    reader.read_line(&mut request).expect("request line");
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    let mut authorization = String::new();
    let mut length = 0usize;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).expect("request header");
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "authorization" => authorization.push_str(value.trim()),
            "content-length" => length = value.trim().parse().expect("content length"),
            _ => {}
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body).expect("request body");
    let payload = r#"{"choices":[{"message":{"content":"pong"}}]}"#;
    let head = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        payload.len()
    );
    let mut writer = stream;
    writer.write_all(head.as_bytes()).expect("response head");
    writer.write_all(payload.as_bytes()).expect("response body");
    writer.flush().expect("response flush");
    Seen {
        method,
        path,
        authorization,
    }
}

fn write_node_project(root: &Path) {
    std::fs::write(root.join("package.json"), "{\"type\":\"module\"}\n").expect("package.json");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("pi/stellwerk_transport.ts");
    std::fs::copy(source, root.join("stellwerk_transport.ts")).expect("real transport copied");
    let ai = root.join("node_modules/@earendil-works/pi-ai");
    std::fs::create_dir_all(&ai).expect("pi-ai directory");
    std::fs::write(ai.join("package.json"), PI_AI_PACKAGE).expect("pi-ai package");
    std::fs::write(ai.join("index.js"), PI_AI_SHIM).expect("pi-ai shim");
    let coding = root.join("node_modules/@earendil-works/pi-coding-agent");
    std::fs::create_dir_all(&coding).expect("coding-agent directory");
    std::fs::write(coding.join("package.json"), PI_CODING_PACKAGE).expect("coding-agent package");
    std::fs::write(coding.join("index.js"), PI_CODING_SHIM).expect("coding-agent shim");
    std::fs::write(root.join("harness.mjs"), HARNESS).expect("harness");
}

#[test]
fn real_transport_reaches_fake_model_endpoint() {
    let root = scratch("model");
    let socket_dir = root.join("sock");
    let (base, http) = serve_model();
    let model = ModelProxy::bind(&socket_dir).expect("model proxy");
    let model_socket = model.socket().to_path_buf();
    let token = Token::new("test", TOKEN).expect("token");
    let backend = HttpBackend::new(&base, "fake-model", TokenProxy::new(token)).expect("backend");
    let serving = std::thread::spawn(move || model.serve_once(&backend).expect("serve model turn"));
    write_node_project(&root);
    let output = Command::new("node")
        .arg("harness.mjs")
        .current_dir(&root)
        .env("STELLWERK_MODEL_SOCK", &model_socket)
        .env("STELLWERK_GATE_SOCK", socket_dir.join("gate.sock"))
        .output()
        .expect("run node harness");
    if !output.status.success() {
        panic!(
            "node harness failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let report: Value = serde_json::from_slice(&output.stdout).expect("harness JSON");
    assert!(
        report["error"].is_null(),
        "transport error: {}",
        report["error"]
    );
    let served = serving.join().expect("serve thread");
    let seen = http.join().expect("http thread");
    assert_eq!(served, Served::Turn);
    assert_eq!(seen.method, "POST");
    assert_eq!(seen.path, "/v1/chat/completions");
    assert_eq!(seen.authorization, format!("Bearer {TOKEN}"));
    assert_eq!(report["provider"], "stellwerk");
    let names: Vec<&str> = report["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|tool| tool.as_str().expect("tool name"))
        .collect();
    assert_eq!(names, ["bash", "read", "edit", "write"]);
    assert_eq!(report["text"], "pong");
    assert_eq!(report["stopReason"], "stop");
}
