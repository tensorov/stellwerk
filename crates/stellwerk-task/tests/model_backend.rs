//! N2-00g3: The primary backend talks to an OpenAI-compatible service via HTTP.
//!
//! Here is a real server, but it's local: TLS is checked separately and isn't involved in these tests.
//! It doesn't participate in `http` Access is only allowed on loopback, and this is also checked.
//! Request form (path, host, type, body) and response parsing: text, tool calls and
//! refusals. Silent empty step is forbidden — "the service did not say" and "the service replied"
//! The results must be different.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use stellwerk_task::m5::model_backend::HttpBackend;
use stellwerk_task::m5::model_transport::{
    AssistantCall, BackendError, ErrorCode, Frame, ModelBackend, ModelProxy, TokenUsage, ToolDef,
    TurnMessage, TurnRequest, TurnTimings,
};
use stellwerk_task::m5::secrets::{Token, TokenProxy};

const VALUE: &str = "nd-t0ken-for-backend-tests";
const MODEL: &str = "test-model";

fn backend(url: &str) -> HttpBackend {
    let token = TokenProxy::new(Token::new("NEURALDEEP_TOKEN", VALUE).expect("Token is set."));
    HttpBackend::new(url, MODEL, token).expect("Backend is built.")
}

fn user(text: &str) -> TurnMessage {
    TurnMessage::User {
        text: text.to_owned(),
    }
}

/// Reads the entire request from start to finish. `content-length`Without it, the body would remain in the sandbox, and the server.
/// Only headers are checked.
fn read_request(stream: &mut TcpStream) -> String {
    let mut reader = BufReader::new(stream.try_clone().expect("Socket clone is performed."));
    let mut head = String::new();
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .expect("The request string is provided.");
        head.push_str(&line);
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    let length: usize = head
        .lines()
        .find_map(|line| {
            line.to_lowercase()
                .strip_prefix("content-length:")
                .map(|value| {
                    value
                        .trim()
                        .parse()
                        .expect("The length is given as a number.")
                })
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader
        .read_exact(&mut body)
        .expect("The request body is sent.");
    head.push_str(&String::from_utf8_lossy(&body));
    head
}

/// The connection is accepted from the ceiling: the backend that goes nowhere must fail.
/// Tests are done in seconds, not threads. `accept` Do not keep the flow until the timeout of the run.
fn accept_within(listener: &TcpListener) -> TcpStream {
    listener
        .set_nonblocking(true)
        .expect("non-blocking listener");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match listener.accept() {
            Ok((stream, _)) => return stream,
            Err(why) if why.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(
                    Instant::now() < deadline,
                    "backend did not connect within 5 seconds."
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(why) => panic!("Connection: {why}"),
        }
    }
}

/// One request — one answer. `worker` Returns the received request: assertions about the form.
/// They are done in the test, not inside the server, otherwise the request text would have been lost.
struct Served {
    url: String,
    worker: JoinHandle<String>,
}

fn serve(code: u16, body: impl FnOnce(&str) -> String + Send + 'static) -> Served {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Local port.");
    let port = listener.local_addr().expect("Address.").port();
    let url = format!("http://127.0.0.1:{port}/v1");
    let worker = std::thread::spawn(move || {
        let mut stream = accept_within(&listener);
        let request = read_request(&mut stream);
        let body = body(&request);
        let response = format!(
            "HTTP/1.1 {code} X\r\ncontent-type: application/json\r\n\
             content-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        );
        stream
            .write_all(response.as_bytes())
            .expect("Response recorded.");
        stream.flush().expect("Response sent.");
        request
    });
    Served { url, worker }
}

/// P. 1: The path goes to `/chat/completions` The host, type, and body, and the role of the user
/// reaches the body, not converting it into a request string.
#[test]
fn a_text_turn_reaches_the_service_as_chat_completions() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"pong"}}]}"#.to_owned()
    });
    let frames = backend(&served.url)
        .turn(&[user("ping")])
        .expect("The process.");
    let request = served.worker.join().expect("server finished");

    assert!(
        request.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(request.contains("host: 127.0.0.1:"), "{request}");
    assert!(
        request.contains("content-type: application/json"),
        "{request}"
    );
    assert!(
        request.contains(&format!("authorization: Bearer {VALUE}")),
        "{request}"
    );
    let body = request
        .split("\r\n\r\n")
        .nth(1)
        .expect("The request body is sent.");
    let json: serde_json::Value = serde_json::from_str(body).expect("The body is JSON.");
    assert_eq!(json["model"], MODEL);
    assert_eq!(json["messages"][0]["role"], "user");
    assert_eq!(json["messages"][0]["content"], "ping");
    assert_eq!(json["stream"], false);

    assert!(matches!(&frames[0], Frame::Text { text } if text == "pong"));
    assert_eq!(frames.len(), 1);
}

/// P. 2: `tool_calls` become gate-ids with IDs as identifiers, linked by gate Pi.
/// call with response. arguments parsed from string: unparsed arguments are ignored. `{}` silently.
#[test]
fn tool_calls_become_frames_and_their_arguments_are_parsed() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":null,"tool_calls":[
            {"id":"call_1","function":{"name":"bash","arguments":"{\"cmd\":\"touch x\"}"}},
            {"id":"call_2","function":{"name":"read","arguments":"{\"path\":\"a\"}"}}]}}]}"#
            .to_owned()
    });
    let frames = backend(&served.url)
        .turn(&[user("go")])
        .expect("The process.");
    served.worker.join().expect("server finished");

    assert_eq!(frames.len(), 2);
    match (&frames[0], &frames[1]) {
        (
            Frame::ToolCall {
                id: first,
                name: one,
                input: input_one,
            },
            Frame::ToolCall {
                id: second,
                name: two,
                input: input_two,
            },
        ) => {
            assert_eq!(first, "call_1");
            assert_eq!(one, "bash");
            assert_eq!(input_one["cmd"], "touch x");
            assert_eq!(second, "call_2");
            assert_eq!(two, "read");
            assert_eq!(input_two["path"], "a");
        }
        other => panic!("Two calls to tools, not. {other:?}"),
    }
}

/// P. 3: not-2xx — refusal with code. The body of the response is already discarded by that point, so the token value is absent even when the service acknowledged the header.
/// the sandbox is a place to experiment with Rust code without affecting the real system.
#[test]
fn a_failed_status_carries_the_code_and_never_the_token() {
    let served = serve(401, |request| format!("{{\"echo\":\"{request}\"}}"));
    let refused = backend(&served.url)
        .turn(&[user("ping")])
        .expect_err("Not-2xx — refusal.");
    served.worker.join().expect("server finished");
    let shown = format!("{}{refused:?}", refused.message);
    assert!(shown.contains("401"), "{shown}");
    assert!(!shown.contains(VALUE), "{shown}");
}

/// End-to-end acceptance is not a rejected answer, but a real refusal: otherwise, "the service replied with garbage".
/// It would have looked like "the model was silent".
#[test]
fn a_malformed_response_is_an_error_not_an_empty_turn() {
    let served = serve(200, |_| "not json".to_owned());
    let refused = backend(&served.url)
        .turn(&[user("ping")])
        .expect_err("Garbage — refusal.");
    served.worker.join().expect("server finished");
    assert!(refused.message.contains("json"), "{}", refused.message);
}

/// It was an empty list. `choices` There was no data, not a completed move. Rule 6.
#[test]
fn empty_choices_are_an_error_not_a_finished_turn() {
    let served = serve(200, |_| r#"{"choices":[]}"#.to_owned());
    let refused = backend(&served.url)
        .turn(&[user("ping")])
        .expect_err("Empty selection — refusal.");
    served.worker.join().expect("server finished");
    assert!(refused.message.contains("choices"), "{}", refused.message);
}

/// The request body is in JSON format: headers are separated by an empty line, and all tests are handled the same way.
fn body(request: &str) -> serde_json::Value {
    let raw = request
        .split("\r\n\r\n")
        .nth(1)
        .expect("The request body is sent.");
    serde_json::from_str(raw).expect("The body is JSON.")
}

/// A non-empty set goes into the body as `tools`and the definition does not lose its scheme.
#[test]
fn the_request_offers_the_turn_tools() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"ok"}}]}"#.to_owned()
    });
    let request = TurnRequest {
        thinking: None,
        tools: Some(vec![ToolDef {
            name: "bash".to_owned(),
            description: "run a shell command".to_owned(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {"cmd": {"type": "string"}},
                "required": ["cmd"],
            }),
        }]),
        messages: vec![user("go")],
    };
    let frames = backend(&served.url)
        .turn_request(&request)
        .expect("Tool session.");
    let raw = served.worker.join().expect("server finished");
    let json = body(&raw);

    let tools = json["tools"].as_array().expect("tools — array.");
    assert_eq!(tools.len(), 1);
    let function = &tools[0]["function"];
    assert_eq!(function["name"], "bash");
    assert_eq!(function["description"], "run a shell command");
    assert_eq!(function["parameters"]["type"], "object");
    assert_eq!(
        function["parameters"]["properties"]["cmd"]["type"],
        "string"
    );
    assert!(matches!(&frames[0], Frame::Text { text } if text == "ok"));
}

#[test]
fn a_budgeted_turn_sends_max_tokens() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"ok"}}]}"#.to_owned()
    });
    let request = TurnRequest {
        thinking: None,
        tools: None,
        messages: vec![user("go")],
    };
    backend(&served.url)
        .turn_measured_budget(&request, 77)
        .expect("Budgetary session.");
    let raw = served.worker.join().expect("server finished");
    let json = body(&raw);
    assert_eq!(json["max_tokens"], 77);
    assert!(
        json.get("chat_template_kwargs").is_none(),
        "backend default thinking must stay untouched: {raw}"
    );
}

#[test]
fn a_budgeted_turn_can_suppress_thinking() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"NO"},"finish_reason":"stop"}]}"#.to_owned()
    });
    let request = TurnRequest {
        thinking: Some(false),
        tools: Some(Vec::new()),
        messages: vec![user("Reply with exactly one word: YES or NO.")],
    };
    backend(&served.url)
        .turn_measured_budget(&request, 8)
        .expect("finalization turn");
    let raw = served.worker.join().expect("server finished");
    let json = body(&raw);
    assert_eq!(json["max_tokens"], 8);
    assert_eq!(json["chat_template_kwargs"]["enable_thinking"], false);
    assert!(json.get("tools").is_none(), "{raw}");
}

/// A truncated empty completion is data, not malformed: it carries no answer
/// but its usage still has to reach the ledger.
#[test]
fn a_truncated_empty_response_is_an_explicit_length_outcome() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":null},"finish_reason":"length"}],"usage":{"prompt_tokens":12,"completion_tokens":5}}"#
            .to_owned()
    });
    let measured = backend(&served.url)
        .turn_measured_budget(
            &TurnRequest {
                thinking: None,
                tools: Some(Vec::new()),
                messages: vec![user("go")],
            },
            5,
        )
        .expect("truncated turn is still measurable");
    served.worker.join().expect("server finished");

    assert!(measured.frames.is_empty());
    assert_eq!(measured.finish_reason.as_deref(), Some("length"));
    assert_eq!(
        measured.usage,
        Some(TokenUsage {
            prompt_tokens: 12,
            completion_tokens: 5,
        })
    );
    assert_eq!(measured.timings, None);
}

/// P. 7: `Some([])` — conscious "tools are not", not `"tools":[]`: key is not.
#[test]
fn an_empty_tool_set_sends_no_tools_key() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"ok"}}]}"#.to_owned()
    });
    let request = TurnRequest {
        thinking: None,
        tools: Some(Vec::new()),
        messages: vec![user("go")],
    };
    backend(&served.url)
        .turn_request(&request)
        .expect("End-to-end acceptance");
    let raw = served.worker.join().expect("server finished");
    assert!(body(&raw).get("tools").is_none(), "{raw}");
}

/// P. 8: legacy `None` does not generate a key `tools` — a set is unknown, not empty.
#[test]
fn a_legacy_turn_sends_no_tools_key() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"ok"}}]}"#.to_owned()
    });
    let request = TurnRequest {
        thinking: None,
        tools: None,
        messages: vec![user("go")],
    };
    backend(&served.url)
        .turn_request(&request)
        .expect("Legacy acceptance");
    let raw = served.worker.join().expect("server finished");
    assert!(body(&raw).get("tools").is_none(), "{raw}");
}

/// P. 9: each tool is exactly a wrapper `function` with three fields, the order is preserved.
#[test]
fn tools_render_as_function_definitions() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"ok"}}]}"#.to_owned()
    });
    let request = TurnRequest {
        thinking: None,
        tools: Some(vec![
            ToolDef {
                name: "read".to_owned(),
                description: "read a file".to_owned(),
                parameters: serde_json::json!({"type": "object", "properties": {}}),
            },
            ToolDef {
                name: "write".to_owned(),
                description: "write a file".to_owned(),
                parameters: serde_json::json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                }),
            },
        ]),
        messages: vec![user("go")],
    };
    backend(&served.url)
        .turn_request(&request)
        .expect("End-to-end acceptance with two tools");
    let raw = served.worker.join().expect("server finished");
    let json = body(&raw);
    let tools = json["tools"].as_array().expect("tools — array.");

    assert_eq!(tools.len(), 2);
    let names: Vec<&str> = tools
        .iter()
        .map(|tool| tool["function"]["name"].as_str().expect("String name"))
        .collect();
    assert_eq!(names, ["read", "write"]);
    for tool in tools {
        let wrapper = tool.as_object().expect("Wrapper — object");
        assert_eq!(wrapper.len(), 2);
        assert_eq!(wrapper["type"], "function");
        let function = wrapper["function"].as_object().expect("Function — object");
        assert_eq!(function.len(), 3);
        assert!(function.contains_key("name"));
        assert!(function.contains_key("description"));
        assert!(function.contains_key("parameters"));
    }
    assert_eq!(tools[0]["function"]["description"], "read a file");
    assert_eq!(
        tools[1]["function"]["parameters"],
        serde_json::json!({"type": "object", "properties": {"path": {"type": "string"}}})
    );
}

/// The measured turn carries OpenAI usage and llama.cpp timings verbatim.
#[test]
fn a_measured_turn_carries_usage_and_llama_timings() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":123,"completion_tokens":45,"total_tokens":168},"timings":{"prompt_n":123,"prompt_ms":12.5,"predicted_n":45,"predicted_ms":7.25}}"#
            .to_owned()
    });
    let request = TurnRequest {
        thinking: None,
        tools: None,
        messages: vec![user("ping")],
    };
    let measured = backend(&served.url)
        .turn_measured(&request)
        .expect("measured turn");
    served.worker.join().expect("server finished");

    assert_eq!(
        measured.usage,
        Some(TokenUsage {
            prompt_tokens: 123,
            completion_tokens: 45,
        })
    );
    assert_eq!(
        measured.timings,
        Some(TurnTimings {
            prompt_ms: 12.5,
            predicted_ms: 7.25,
        })
    );
    assert!(matches!(&measured.frames[..], [Frame::Text { text }] if text == "ok"));
    assert_eq!(measured.finish_reason.as_deref(), Some("stop"));
}

/// Missing accounting blocks remain explicitly absent, never zero-filled.
#[test]
fn a_response_without_usage_or_timings_has_none_accounting() {
    let served = serve(200, |_| {
        r#"{"choices":[{"message":{"content":"ok"}}]}"#.to_owned()
    });
    let measured = backend(&served.url)
        .turn_measured(&TurnRequest {
            thinking: None,
            tools: None,
            messages: vec![user("ping")],
        })
        .expect("measured turn");
    served.worker.join().expect("server finished");

    assert_eq!(measured.usage, None);
    assert_eq!(measured.timings, None);
    assert!(matches!(&measured.frames[..], [Frame::Text { text }] if text == "ok"));
}

/// A partial accounting block is refused rather than completed with zeros.
#[test]
fn partial_accounting_blocks_are_refused() {
    let cases = [
        (
            r#"{"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":12}}"#,
            "completion_tokens",
        ),
        (
            r#"{"choices":[{"message":{"content":"ok"}}],"timings":{"prompt_ms":1.5}}"#,
            "predicted_ms",
        ),
        (
            r#"{"choices":[{"message":{"content":"ok"}}],"usage":{"prompt_tokens":-1,"completion_tokens":2}}"#,
            "prompt_tokens",
        ),
    ];
    for (body, field) in cases {
        let served = serve(200, |_| body.to_owned());
        let refused = backend(&served.url)
            .turn_measured(&TurnRequest {
                thinking: None,
                tools: None,
                messages: vec![user("ping")],
            })
            .expect_err("partial accounting must fail");
        served.worker.join().expect("server finished");
        assert!(refused.message.contains(field), "{}", refused.message);
    }
}

struct EchoBackend;

impl ModelBackend for EchoBackend {
    fn turn(&self, messages: &[TurnMessage]) -> Result<Vec<Frame>, BackendError> {
        Ok(vec![Frame::Text {
            text: format!("{} message(s)", messages.len()),
        }])
    }
}

/// The backend without accounting returns explicitly. `None` blocks, never zeros.
#[test]
fn a_backend_without_accounting_reports_explicit_absence() {
    let measured = EchoBackend
        .turn_measured(&TurnRequest {
            thinking: None,
            tools: None,
            messages: vec![user("ping")],
        })
        .expect("measured turn");

    assert!(matches!(&measured.frames[..], [Frame::Text { text }] if text == "1 message(s)"));
    assert_eq!(measured.usage, None);
    assert_eq!(measured.timings, None);
}

fn chat_ok() -> Served {
    serve(200, |_| {
        r#"{"choices":[{"message":{"content":"ok"}}]}"#.to_owned()
    })
}

fn sent(served: Served, messages: &[TurnMessage]) -> serde_json::Value {
    backend(&served.url).turn(messages).expect("The process.");
    body(&served.worker.join().expect("server finished"))
}

fn call(id: &str, name: &str, arguments: serde_json::Value) -> AssistantCall {
    AssistantCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments,
    }
}

fn assistant(text: Option<&str>, tool_calls: Vec<AssistantCall>) -> TurnMessage {
    TurnMessage::Assistant {
        text: text.map(str::to_owned),
        tool_calls,
    }
}

fn tool(tool_call_id: &str, name: &str, text: &str, is_error: bool) -> TurnMessage {
    TurnMessage::Tool {
        tool_call_id: tool_call_id.to_owned(),
        name: name.to_owned(),
        text: text.to_owned(),
        is_error,
    }
}

/// The result of the tool goes the same as the one that created it. `tool_call_id`The assistant message carries made calls in order, not losing them.
#[test]
fn a_tool_result_keeps_the_call_id_it_answers() {
    let messages = vec![
        user("go"),
        assistant(
            None,
            vec![call("call_1", "bash", serde_json::json!({"cmd": "true"}))],
        ),
        tool("call_1", "bash", "done", false),
    ];
    let json = sent(chat_ok(), &messages);
    assert_eq!(json["messages"][2]["role"], "tool");
    assert_eq!(json["messages"][2]["tool_call_id"], "call_1");
    assert_eq!(json["messages"][2]["content"], "done");
    assert_eq!(json["messages"][1]["tool_calls"][0]["id"], "call_1");
}

/// The assistant message does not lose the calls it carries.
#[test]
fn an_assistant_turn_carries_the_calls_it_made() {
    let messages = vec![
        user("go"),
        assistant(
            Some("Do"),
            vec![
                call("call_1", "bash", serde_json::json!({"cmd": "true"})),
                call("call_2", "read", serde_json::json!({"path": "a"})),
            ],
        ),
    ];
    let json = sent(chat_ok(), &messages);
    let calls = json["messages"][1]["tool_calls"]
        .as_array()
        .expect("tool_calls — array");
    assert_eq!(json["messages"][1]["content"], "Do");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["id"], "call_1");
    assert_eq!(calls[0]["function"]["name"], "bash");
    assert_eq!(calls[1]["id"], "call_2");
    assert_eq!(calls[1]["function"]["name"], "read");
}

/// The system message remains system, not changing into a user reply.
#[test]
fn a_system_message_stays_a_system_message() {
    let messages = vec![
        TurnMessage::System {
            text: "Rules".to_owned(),
        },
        user("go"),
    ];
    let json = sent(chat_ok(), &messages);
    assert_eq!(json["messages"][0]["role"], "system");
    assert_eq!(json["messages"][0]["content"], "Rules");
    assert_eq!(json["messages"][1]["role"], "user");
}

/// The tool message is role/content. `tool_call_id`The system message remains system, not changing into a user reply. `name` Does not leave, error - marker.
#[test]
fn tool_results_render_as_openai_tool_messages() {
    let messages = vec![
        tool("call_ok", "bash", "Output", false),
        tool("call_err", "bash", "boom", true),
    ];
    let json = sent(chat_ok(), &messages);
    assert_eq!(json["messages"][0]["role"], "tool");
    assert_eq!(json["messages"][0]["tool_call_id"], "call_ok");
    assert_eq!(json["messages"][0]["content"], "Output");
    assert_eq!(
        json["messages"][1]["content"],
        "<tool_error>boom</tool_error>"
    );
    assert!(json["messages"][0].get("name").is_none());
    assert!(json["messages"][1].get("name").is_none());
}

#[test]
fn an_assistant_tool_call_renders_arguments_as_a_string() {
    let messages = vec![assistant(
        None,
        vec![call(
            "call_1",
            "bash",
            serde_json::json!({"cmd": "touch x"}),
        )],
    )];
    let json = sent(chat_ok(), &messages);
    let rendered = &json["messages"][0]["tool_calls"][0];
    assert_eq!(rendered["type"], "function");
    let arguments = rendered["function"]["arguments"]
        .as_str()
        .expect("Arguments — string, not JSON object");
    let parsed: serde_json::Value = serde_json::from_str(arguments).expect("line — JSON");
    assert_eq!(parsed, serde_json::json!({"cmd": "touch x"}));
}

/// Backend that remembers conversation: tests parsing go through real. `parse`.
struct Capturing(Mutex<Vec<TurnMessage>>);

impl ModelBackend for Capturing {
    fn turn(&self, messages: &[TurnMessage]) -> Result<Vec<Frame>, BackendError> {
        *self.0.lock().expect("log journal") = messages.to_vec();
        Ok(vec![Frame::Text {
            text: "ok".to_owned(),
        }])
    }
}

fn turn(messages: &str) -> String {
    format!("{{\"kind\":\"turn\",\"tools\":[],\"messages\":{messages}}}\n")
}

fn read_until_terminal(stream: &UnixStream) -> Vec<Frame> {
    let mut frames = Vec::new();
    for line in BufReader::new(stream.try_clone().expect("Socket clone is performed.")).lines() {
        let frame: Frame =
            serde_json::from_str(&line.expect("The answer is read.")).expect("Frame is JSON:");
        let terminal = matches!(frame, Frame::Done { .. } | Frame::Error { .. });
        frames.push(frame);
        if terminal {
            break;
        }
    }
    frames
}

/// One request through real socket: parsing goes. `ModelProxy`- instead of constructor enum.
fn parse_through_proxy(tag: &str, payload: &str) -> (Vec<Frame>, Vec<TurnMessage>) {
    let dir = std::env::temp_dir().join(format!("sw-n2-00j5-{tag}-{}", std::process::id()));
    let proxy = Arc::new(ModelProxy::bind(&dir).expect("proxy listens on socket"));
    let backend = Arc::new(Capturing(Mutex::new(Vec::new())));
    let worker = {
        let proxy = Arc::clone(&proxy);
        let backend = Arc::clone(&backend);
        std::thread::spawn(move || proxy.serve_once(backend.as_ref()))
    };
    let mut stream = UnixStream::connect(proxy.socket()).expect("The client connects.");
    stream
        .write_all(payload.as_bytes())
        .expect("useful is recorded");
    let frames = read_until_terminal(&stream);
    drop(stream);
    worker
        .join()
        .expect("server stream")
        .expect("proxy did not crash");
    let seen = backend.0.lock().expect("log journal").clone();
    (frames, seen)
}

fn refusal_code(frames: &[Frame]) -> ErrorCode {
    match frames {
        [Frame::Error { code, .. }] => *code,
        other => panic!("expected exactly one error frame, not {other:?}"),
    }
}

#[test]
fn a_tool_message_without_a_call_id_is_refused() {
    let payloads = [
        turn(r#"[{"role":"tool","name":"bash","text":"done","is_error":false}]"#),
        turn(r#"[{"role":"tool","tool_call_id":"","name":"bash","text":"done","is_error":false}]"#),
    ];
    for (index, payload) in payloads.into_iter().enumerate() {
        let (frames, seen) = parse_through_proxy(&format!("tool-no-id-{index}"), &payload);
        assert_eq!(refusal_code(&frames), ErrorCode::Schema, "{payload}");
        assert!(seen.is_empty(), "reached backend: {seen:?}");
    }
}

/// P. 16: assistant without text and without calls - not a step, but a violation of the scheme.
#[test]
fn an_assistant_with_neither_text_nor_calls_is_refused() {
    let (frames, seen) = parse_through_proxy("assistant-empty", &turn(r#"[{"role":"assistant"}]"#));
    assert_eq!(refusal_code(&frames), ErrorCode::Schema);
    assert!(seen.is_empty(), "reached backend: {seen:?}");
}

/// P. 17: unknown key message is rejected, not ignored silently.
#[test]
fn an_unknown_message_key_is_refused() {
    let (frames, seen) = parse_through_proxy(
        "unknown-message-key",
        &turn(r#"[{"role":"system","text":"x","image":"y"}]"#),
    );
    assert_eq!(refusal_code(&frames), ErrorCode::Schema);
    assert!(seen.is_empty(), "reached backend: {seen:?}");
}

/// P. 18: absence `tool_calls` Assistant's is an empty list, not "no data".
#[test]
fn tool_calls_default_to_empty() {
    let (frames, seen) = parse_through_proxy(
        "calls-default",
        &turn(r#"[{"role":"assistant","text":"ok"}]"#),
    );
    assert!(
        matches!(frames.last(), Some(Frame::Done { .. })),
        "conversation reached backend: {frames:?}"
    );
    match seen.as_slice() {
        [TurnMessage::Assistant { text, tool_calls }] => {
            assert_eq!(text.as_deref(), Some("ok"));
            assert!(tool_calls.is_empty(), "calls are empty {tool_calls:?}");
        }
        other => panic!("Expected one assistant, not {other:?}"),
    }
}
