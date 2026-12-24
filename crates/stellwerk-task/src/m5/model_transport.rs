//! # Transport model: frames on the host socket
//!
//! Client in the sandbox talks to the host over AF_UNIX. The route selects HOST: in the request schema
//! no nor `url`, no `headers`, no `base_url`, no `model`, and the frame with them is rejected until
//! backend call. One connection request: the second is not executed, even if added
//! to the same stream.
//!
//! Refusals differ by code, not text: unknown `kind`, broken JSON, extra field,
//! schema violation and size exceed — different states; non-UTF-8 and frame break come
//! as `malformed_json` with its message. No refusal looks like `done`, and
//! «client connected and left» — it `NoRequest`, and not success.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// 512 KiB, common for model proxy and gate channel: more — refusal, without waiting
/// end of line.
pub const MAX_FRAME_BYTES: usize = 512 * 1024;

/// Host frame for client. `done` and `error` — different terminal states.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Frame {
    Text {
        text: String,
    },
    ToolCall {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    Done {
        reason: String,
    },
    Error {
        code: ErrorCode,
        message: String,
    },
}

/// Error code. The client distinguishes states by it, not by the message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    UnknownKind,
    MalformedJson,
    UnexpectedField,
    Schema,
    OversizeFrame,
    BackendError,
}

/// Conversation message. The format is set by the role: assistant carries the text and made calls,
/// tool — the call identifier that it closes. Absence `tool_calls` at assistant
/// means an empty list, but «no text, no calls» — is already not a host.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum TurnMessage {
    System {
        text: String,
    },
    User {
        text: String,
    },
    Assistant {
        text: Option<String>,
        #[serde(default)]
        tool_calls: Vec<AssistantCall>,
    },
    Tool {
        tool_call_id: String,
        name: String,
        text: String,
        is_error: bool,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssistantCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
}

/// Definition of the tool proposed by the model. `parameters` — JSON schema of the object.
#[derive(Debug, Deserialize)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

/// Request for execution: optional set of tools and messages.
///
/// `tools: None` — legacy, set is unknown; `Some([])` — deliberate "no tools";
/// `Some(list)` — proposed list. Three states do not merge into one.
#[derive(Debug)]
pub struct TurnRequest {
    pub tools: Option<Vec<ToolDef>>,
    pub messages: Vec<TurnMessage>,
    /// `None` keeps the backend/model default. `Some(false)` suppresses hidden
    /// thinking for this call (used for the final one-word answer so reasoning
    /// cannot consume the whole episode budget).
    pub thinking: Option<bool>,
}

/// Tokens that the service reported in `usage`. Both fields are required if the block is present.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

/// Llama.cpp timings from the block `timings`: prefill and generation separately.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TurnTimings {
    pub prompt_ms: f64,
    pub predicted_ms: f64,
}

/// Measured progress: frames and, if the service returned them, accounting blocks. Absence of the block —
/// explicit `None`, not zero tokens or zero time.
#[derive(Debug, Clone, PartialEq)]
pub struct MeasuredTurn {
    pub frames: Vec<Frame>,
    pub usage: Option<TokenUsage>,
    pub timings: Option<TurnTimings>,
    /// OpenAI-compatible `finish_reason`, verbatim. `None` means the service
    /// did not report one; `Some("length")` means the answer was truncated at
    /// the per-call output ceiling and must not be treated as a final answer.
    pub finish_reason: Option<String>,
}

/// Backend response: text deltas and requested calls. Terminal `done` adds
/// proxy — backend does not decide if the turn is over.
pub trait ModelBackend: Send + Sync {
    fn turn(&self, messages: &[TurnMessage]) -> Result<Vec<Frame>, BackendError>;

    /// Turn with explicit toolset. Backend without tool support rejects
    /// non-empty set, and `None` and `Some([])` passes through `turn`.
    fn turn_request(&self, request: &TurnRequest) -> Result<Vec<Frame>, BackendError> {
        match &request.tools {
            Some(tools) if !tools.is_empty() => Err(BackendError {
                message: "backend does not accept tools".to_owned(),
            }),
            _ => self.turn(&request.messages),
        }
    }

    /// Run with accounting. Backend, non-communicating accounting, returns frames and explicit `None` in
    /// In blocks, to 'unknown' cannot be taken as zero.
    fn turn_measured(&self, request: &TurnRequest) -> Result<MeasuredTurn, BackendError> {
        self.turn_request(request).map(|frames| MeasuredTurn {
            frames,
            usage: None,
            timings: None,
            finish_reason: None,
        })
    }

    /// Measured turn with an explicit per-call output ceiling. Backends that
    /// cannot enforce the ceiling must refuse rather than silently overrun an
    /// episode's K_out budget.
    fn turn_measured_budget(
        &self,
        _request: &TurnRequest,
        max_tokens: u64,
    ) -> Result<MeasuredTurn, BackendError> {
        Err(BackendError {
            message: format!("backend cannot enforce per-call max_tokens={max_tokens}"),
        })
    }
}

/// Backend could not respond. Separately from 'answered with an empty run'.
#[derive(Debug, Error)]
#[error("model backend refused the turn: {message}")]
pub struct BackendError {
    pub message: String,
}

/// Connection service result: three states, not 'success/failure'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Served {
    Turn,
    NoRequest,
    Refused,
}

type Refusal = (ErrorCode, String);

fn refusal(code: ErrorCode, message: impl Into<String>) -> Refusal {
    (code, message.into())
}

/// Host proxy: listens on a socket in the host's directory and deletes the file upon destruction.
pub struct ModelProxy {
    listener: UnixListener,
    socket: PathBuf,
}

impl ModelProxy {
    pub fn bind(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let socket = dir.join("model.sock");
        let listener = UnixListener::bind(&socket)?;
        Ok(Self { listener, socket })
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// One connection — one request. After the response, the connection is closed.
    pub fn serve_once(&self, backend: &dyn ModelBackend) -> io::Result<Served> {
        let (stream, _address) = self.listener.accept()?;
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let parsed = match read_frame(&mut reader)? {
            ReadOutcome::Eof => return Ok(Served::NoRequest),
            ReadOutcome::Refused(error) => Err(error),
            ReadOutcome::Frame(text) => parse(&text),
        };
        let served = match parsed {
            Err((code, message)) => {
                write_frame(&mut writer, &Frame::Error { code, message })?;
                Served::Refused
            }
            Ok(request) => match backend.turn_request(&request) {
                Ok(frames) => {
                    // `tools` — model hint, not an authorization boundary: any
                    // `Frame::ToolCall` that reaches the client, including names outside
                    // of the proposed set. The call decision is made by the gate.
                    let reason = if frames
                        .iter()
                        .any(|frame| matches!(frame, Frame::ToolCall { .. }))
                    {
                        "tool_use"
                    } else {
                        "stop"
                    };
                    for frame in frames {
                        write_frame(&mut writer, &frame)?;
                    }
                    write_frame(
                        &mut writer,
                        &Frame::Done {
                            reason: reason.to_owned(),
                        },
                    )?;
                    Served::Turn
                }
                Err(error) => {
                    write_frame(
                        &mut writer,
                        &Frame::Error {
                            code: ErrorCode::BackendError,
                            message: error.to_string(),
                        },
                    )?;
                    Served::Refused
                }
            },
        };
        // The frame tail is read until EOF: closing the socket with unread bytes sends RST,
        // and the client will not see the denial. The threshold is the same as that of the frame.
        let tail = &mut reader.by_ref().take(MAX_FRAME_BYTES as u64);
        io::copy(tail, &mut io::sink())?;
        Ok(served)
    }
}

impl Drop for ModelProxy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

enum ReadOutcome {
    Frame(String),
    Eof,
    Refused(Refusal),
}

/// Reading with a limit: `take` stops reading, preventing the buffer from going beyond the limit.
fn read_frame(reader: &mut BufReader<UnixStream>) -> io::Result<ReadOutcome> {
    let mut frame = Vec::new();
    let read = reader
        .by_ref()
        .take(MAX_FRAME_BYTES as u64 + 1)
        .read_until(b'\n', &mut frame)?;
    if read == 0 {
        return Ok(ReadOutcome::Eof);
    }
    if frame.len() > MAX_FRAME_BYTES {
        return Ok(ReadOutcome::Refused(refusal(
            ErrorCode::OversizeFrame,
            format!("frame exceeds {MAX_FRAME_BYTES} bytes"),
        )));
    }
    if !frame.ends_with(b"\n") {
        return Ok(ReadOutcome::Refused(refusal(
            ErrorCode::MalformedJson,
            "frame ended before its newline",
        )));
    }
    frame.pop();
    match String::from_utf8(frame) {
        Ok(text) => Ok(ReadOutcome::Frame(text)),
        Err(_) => Ok(ReadOutcome::Refused(refusal(
            ErrorCode::MalformedJson,
            "frame is not UTF-8",
        ))),
    }
}

fn parse(text: &str) -> Result<TurnRequest, Refusal> {
    let value: serde_json::Value = serde_json::from_str(text)
        .map_err(|error| refusal(ErrorCode::MalformedJson, format!("not valid JSON: {error}")))?;
    let Some(object) = value.as_object() else {
        return Err(refusal(ErrorCode::Schema, "frame is not a JSON object"));
    };
    let kind = object
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| refusal(ErrorCode::Schema, "frame has no string `kind`"))?;
    if kind != "turn" {
        return Err(refusal(
            ErrorCode::UnknownKind,
            format!("unknown kind `{kind}`"),
        ));
    }
    let extra = object
        .keys()
        .find(|key| !matches!(key.as_str(), "kind" | "tools" | "messages"));
    if let Some(field) = extra {
        return Err(refusal(
            ErrorCode::UnexpectedField,
            format!("unexpected field `{field}`"),
        ));
    }
    let tools = match object.get("tools") {
        None => {
            return Err(refusal(ErrorCode::Schema, "turn has no `tools` field"));
        }
        Some(serde_json::Value::Array(_)) => {
            let tools: Vec<ToolDef> = serde_json::from_value(object["tools"].clone())
                .map_err(|error| refusal(ErrorCode::Schema, error.to_string()))?;
            for tool in &tools {
                if tool.name.is_empty() {
                    return Err(refusal(
                        ErrorCode::Schema,
                        "tool definition has an empty `name`",
                    ));
                }
                if !tool.parameters.is_object() {
                    return Err(refusal(
                        ErrorCode::Schema,
                        format!("tool `{}` parameters are not an object", tool.name),
                    ));
                }
            }
            Some(tools)
        }
        Some(_) => {
            return Err(refusal(
                ErrorCode::Schema,
                "`tools` is present but not an array",
            ));
        }
    };
    let messages = object
        .get("messages")
        .ok_or_else(|| refusal(ErrorCode::Schema, "frame has no `messages`"))?;
    let raw_messages = messages
        .as_array()
        .ok_or_else(|| refusal(ErrorCode::Schema, "`messages` is not an array"))?;
    for raw in raw_messages {
        validate_message_keys(raw)?;
    }
    let messages: Vec<TurnMessage> = serde_json::from_value(messages.clone())
        .map_err(|error| refusal(ErrorCode::Schema, error.to_string()))?;
    validate_messages(&messages)?;
    Ok(TurnRequest {
        tools,
        messages,
        thinking: None,
    })
}

/// Parsing raw keys before deserialization: `serde` would silently swallow an unknown key,
/// and the extra field would become indistinguishable from an intentional message.
fn validate_message_keys(raw: &serde_json::Value) -> Result<(), Refusal> {
    let Some(object) = raw.as_object() else {
        return Err(refusal(ErrorCode::Schema, "message is not a JSON object"));
    };
    let role = object
        .get("role")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| refusal(ErrorCode::Schema, "message has no string `role`"))?;
    let (allowed, required): (&[&str], &[&str]) = match role {
        "system" | "user" => (&["role", "text"], &["role", "text"]),
        "assistant" => (&["role", "text", "tool_calls"], &["role"]),
        "tool" => (
            &["role", "tool_call_id", "name", "text", "is_error"],
            &["role", "tool_call_id", "name", "text", "is_error"],
        ),
        other => {
            return Err(refusal(
                ErrorCode::Schema,
                format!("unknown message role `{other}`"),
            ));
        }
    };
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(refusal(
            ErrorCode::Schema,
            format!("unexpected key `{key}` in a `{role}` message"),
        ));
    }
    if let Some(key) = required.iter().find(|key| !object.contains_key(**key)) {
        return Err(refusal(
            ErrorCode::Schema,
            format!("`{role}` message has no `{key}`"),
        ));
    }
    Ok(())
}

/// Semantic check of already parsed messages: empty call ID or tool message
/// calls the conversation non-reproducible without the recipient.
fn validate_messages(messages: &[TurnMessage]) -> Result<(), Refusal> {
    for message in messages {
        match message {
            TurnMessage::Assistant { text, tool_calls } => {
                if text.is_none() && tool_calls.is_empty() {
                    return Err(refusal(
                        ErrorCode::Schema,
                        "assistant message carries neither text nor tool calls",
                    ));
                }
                for call in tool_calls {
                    if call.id.is_empty() {
                        return Err(refusal(ErrorCode::Schema, "tool call has an empty `id`"));
                    }
                    if !call.arguments.is_object() {
                        return Err(refusal(
                            ErrorCode::Schema,
                            format!("tool call `{}` arguments are not an object", call.id),
                        ));
                    }
                }
            }
            TurnMessage::Tool { tool_call_id, .. } => {
                if tool_call_id.is_empty() {
                    return Err(refusal(
                        ErrorCode::Schema,
                        "tool message has an empty `tool_call_id`",
                    ));
                }
            }
            TurnMessage::System { .. } | TurnMessage::User { .. } => {}
        }
    }
    Ok(())
}

fn write_frame(writer: &mut UnixStream, frame: &Frame) -> io::Result<()> {
    let line = serde_json::to_vec(frame).map_err(io::Error::other)?;
    writer.write_all(&[line.as_slice(), b"\n"].concat())?;
    Ok(())
}
