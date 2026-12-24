//! # Authorization channel for the tool
//!
//! Sandbox asks the host DO effect: "Can we call `tool` from this session?".
//! Risk classification and decision remains with the host: in the frame of the application there is neither `risk`, no
//! `module`, no `caller`, no `data`, therefore the sandbox cannot issue a permit.
//!
//! Each response is a separate state. `deny` (prohibited by policy), `suspended`
//! (no one was available to ask), `unclassified` (no data on the risk), `unknown_tool` and
//! `unrecognised_source` (unrecognized call) cannot be linked to either another `allow`:
//! "No one responded" should not be read as "can".

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use stellwerk_gateway::gate::{
    authorize_write, decide, writes_content, AuthorizedCall, CallDecision, CallRequest,
    ContentDigest, RequestedCall, Verdict,
};

use super::model_transport::MAX_FRAME_BYTES;
use super::session_identity::{Adjudication, IdentityError, SessionDescription};

/// Sandbox request. Risk and permissions of the host take from its policy, not from the cadre.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateRequest {
    pub kind: String,
    pub tool: String,
    pub parent_tool_call_id: Option<String>,
    /// The path on which the tool is going to act (`event.input.path` in Pi).
    /// `None` — they sent without a path; for a writing tool, this is the absence of data,
    /// but not "path is not needed".
    #[serde(default)]
    pub path: Option<String>,
    /// Full argument of the call. `None` — no arguments; for a writing instrument
    /// the path is the absence of data, not 'empty body'.
    #[serde(default)]
    pub argument: Option<String>,
    /// Declared SHA-256 content. The host checks it against the actual bytes
    /// arguments; `None` for a writing instrument with path — named refusal.
    #[serde(default)]
    pub content_digest: Option<String>,
}

/// Host response. One frame per connection, terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GateAnswer {
    Allow {
        tool: String,
    },
    /// Authorization to record with named basis: path from risk table or
    /// record of approved plan, each together with digest of content. Separate
    /// state, not `Allow`: record allows only `AuthorizedCall`.
    Authorized {
        tool: String,
        scope: String,
    },
    Ask {
        tool: String,
    },
    Suspended {
        tool: String,
    },
    Deny {
        tool: String,
        reason: String,
    },
    UnknownTool {
        tool: String,
        held: Vec<String>,
    },
    UnrecognisedSource {
        parent_tool_call_id: String,
    },
    Unclassified {
        tool: String,
    },
    Refused {
        code: RefusalCode,
        message: String,
    },
}

/// Error code for parsing or checking rights. Client distinguishes states by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalCode {
    UnknownKind,
    MalformedJson,
    UnexpectedField,
    Schema,
    OversizeFrame,
    Identity,
}

/// Basis for `Allow`. Clearly named, to prevent writing resolution cannot be
/// Confuse with reading resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowBasis {
    /// So decided the risk table (`permission_for`).
    RiskTable,
    /// The path coincided with the approved plan record; `scope` — this record literally.
    ApprovedPlan { scope: String },
}

/// What does the policy say about the call. `Refused` — named refusal of policy (path outside
/// approved plan), and it has no right to look like `Unclassified`: «prohibited»
/// and «no data» — different states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyVerdict {
    Evaluated {
        request: CallRequest,
        basis: AllowBasis,
    },
    Unclassified,
    Refused {
        reason: String,
    },
}

/// Host policy: the only place where the risk of the tool is known. `None` — data
/// There is no risk, and this is a separate state, not 'zero risk'.
pub trait GatePolicy: Send + Sync {
    fn request_for(&self, call: &Adjudication) -> Option<CallRequest>;

    /// Solution with call argument. Default refuses if the path is provided, but the policy
    /// does not handle it: allowing unprocessed path would mean allowing writing,
    /// about which no one has spoken.
    fn decide_call(&self, call: &Adjudication, path: Option<&str>) -> PolicyVerdict {
        if path.is_some() {
            return PolicyVerdict::Refused {
                reason: "policy_does_not_handle_paths".to_owned(),
            };
        }
        match self.request_for(call) {
            Some(request) => PolicyVerdict::Evaluated {
                request,
                basis: AllowBasis::RiskTable,
            },
            None => PolicyVerdict::Unclassified,
        }
    }
}

/// Connection service result: three states, not 'success/failure'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateServed {
    Answered,
    NoRequest,
    Refused,
}

/// Solution result: response in socket and, if gate authorized writing, itself `AuthorizedCall`.
/// Only `authorized()` allows writing; `Allow` and other responses are not liable.
#[derive(Debug, Clone)]
pub struct GateDecision {
    answer: GateAnswer,
    call: Option<AuthorizedCall>,
}

impl GateDecision {
    pub fn answer(&self) -> &GateAnswer {
        &self.answer
    }

    pub fn authorized(&self) -> Option<&AuthorizedCall> {
        self.call.as_ref()
    }

    pub fn into_answer(self) -> GateAnswer {
        self.answer
    }
}

/// Host channel: listens `gate.sock` in the host catalog and deletes the file upon destruction.
pub struct GateChannel {
    listener: UnixListener,
    socket: PathBuf,
}

impl GateChannel {
    pub fn bind(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let socket = dir.join("gate.sock");
        let listener = UnixListener::bind(&socket)?;
        Ok(Self { listener, socket })
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// One connection — one verdict. The second request is not served.
    pub fn serve_once(
        &self,
        session: &SessionDescription,
        policy: &dyn GatePolicy,
    ) -> io::Result<GateServed> {
        self.serve_once_logged(session, policy)
            .map(|(served, _answer)| served)
    }

    /// The same, but with a response: the triggering leads to solution logging, and 'how many requests'
    /// without the solutions proves nothing.
    pub fn serve_once_logged(
        &self,
        session: &SessionDescription,
        policy: &dyn GatePolicy,
    ) -> io::Result<(GateServed, Option<GateDecision>)> {
        let (stream, _address) = self.listener.accept()?;
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let mut authorized = None;
        let answer = match read_request(&mut reader)? {
            ReadOutcome::Eof => return Ok((GateServed::NoRequest, None)),
            ReadOutcome::Refused(code, message) => GateAnswer::Refused { code, message },
            ReadOutcome::Request(request) => answer_for(session, policy, &request, &mut authorized),
        };
        write_answer(&mut writer, &answer)?;
        // Tail reads until EOF: closing with unread bytes sends RST, and the client
        // does not see the actual response. The limit is the same as the frame's.
        let tail = &mut reader.by_ref().take(MAX_FRAME_BYTES as u64);
        io::copy(tail, &mut io::sink())?;
        let decision = GateDecision {
            answer,
            call: authorized,
        };
        let served = match decision.answer() {
            GateAnswer::Refused { .. } => GateServed::Refused,
            _ => GateServed::Answered,
        };
        Ok((served, Some(decision)))
    }
}

impl Drop for GateChannel {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

enum ReadOutcome {
    Request(GateRequest),
    Eof,
    Refused(RefusalCode, String),
}

/// Solution for the request for the host: the socket receives `answer()`, and apply the record
/// only by `authorized()`. Public entry point does not issue `AuthorizedCall`
/// outside the gate: the value appears only after `authorize_write` inside.
pub fn decide_request(
    session: &SessionDescription,
    policy: &dyn GatePolicy,
    request: &GateRequest,
) -> GateDecision {
    let mut call = None;
    let answer = answer_for(session, policy, request, &mut call);
    GateDecision { answer, call }
}

fn answer_for(
    session: &SessionDescription,
    policy: &dyn GatePolicy,
    request: &GateRequest,
    authorized: &mut Option<AuthorizedCall>,
) -> GateAnswer {
    let call = match session.adjudicate(&request.tool, request.parent_tool_call_id.as_deref()) {
        Ok(call) => call,
        Err(IdentityError::NoSuchTool { tool, held }) => {
            return GateAnswer::UnknownTool { tool, held };
        }
        Err(IdentityError::UnrecognisedSource {
            parent_tool_call_id,
        }) => {
            return GateAnswer::UnrecognisedSource {
                parent_tool_call_id,
            };
        }
        Err(other) => {
            return GateAnswer::Refused {
                code: RefusalCode::Identity,
                message: other.to_string(),
            };
        }
    };
    let tool = call.tool.clone();
    let requested = match requested_write(request) {
        Ok(requested) => requested,
        Err(reason) => return GateAnswer::Deny { tool, reason },
    };
    match policy.decide_call(&call, request.path.as_deref()) {
        PolicyVerdict::Unclassified => GateAnswer::Unclassified { tool },
        PolicyVerdict::Refused { reason } => GateAnswer::Deny { tool, reason },
        PolicyVerdict::Evaluated {
            request: policy_request,
            basis,
        } => match decide(&policy_request) {
            // The base only annotates the table's permission and never replaces it:
            // if the table says Ask or Deny, the foundation does not convert this into Allow.
            Verdict::Allow => match basis {
                // Risk table allows a pair (tool, path), not the content:
                // Writing call with path gets `AuthorizedCall`, linked with
                // digest, so file replacement after solution will not pass under the same
                // `scope`. Without digest permission for writing is not given.
                AllowBasis::RiskTable => match requested.as_ref() {
                    Some(requested) => {
                        let scope = request.path.as_deref().unwrap_or_default();
                        match authorize_write(requested, scope) {
                            CallDecision::Authorized(call) => {
                                let scope = call.scope().to_owned();
                                *authorized = Some(call);
                                GateAnswer::Authorized { tool, scope }
                            }
                            CallDecision::Refused { reason } => GateAnswer::Deny { tool, reason },
                        }
                    }
                    None if writes_content(&request.tool) && request.path.is_some() => {
                        let path = request.path.as_deref().unwrap_or_default();
                        GateAnswer::Deny {
                            tool,
                            reason: format!(
                                "write_without_content_digest: `{}` with path `{path}` cannot be authorized without a content digest",
                                request.tool
                            ),
                        }
                    }
                    None => GateAnswer::Allow { tool },
                },
                // Writing permission is issued only through `AuthorizedCall`: he
                // Linked with digest of verified content, so file replacement
                // After authentication will not pass under the same `scope`.
                AllowBasis::ApprovedPlan { scope } => match requested.as_ref() {
                    Some(requested) => match authorize_write(requested, &scope) {
                        CallDecision::Authorized(call) => {
                            let scope = call.scope().to_owned();
                            *authorized = Some(call);
                            GateAnswer::Authorized { tool, scope }
                        }
                        CallDecision::Refused { reason } => GateAnswer::Deny { tool, reason },
                    },
                    // Writing call with path, but without digest, does not get approval:
                    // Plan approved the path, not the content, and "no digest" here -
                    // Absence of data, not "file has not changed".
                    None if writes_content(&request.tool) && request.path.is_some() => {
                        let path = request.path.as_deref().unwrap_or_default();
                        GateAnswer::Deny {
                            tool,
                            reason: format!(
                                "write_without_content_digest: `{}` with path `{path}` cannot be authorized without a content digest",
                                request.tool
                            ),
                        }
                    }
                    None => GateAnswer::Authorized { tool, scope },
                },
            },
            Verdict::Ask => GateAnswer::Ask { tool },
            Verdict::Suspended => GateAnswer::Suspended { tool },
            Verdict::Deny { reason } => GateAnswer::Deny { tool, reason },
        },
    }
}

/// Verified writing call. Incomplete new contract (argument without digest or
/// digest without arguments) and digest, not describing the transmitted bytes, — named
/// refusals: "path is" does not mean "content is the same".
///
/// Frame without arguments and digest for `edit` — old `tool_call` Pi, which is still
/// executes built-in tool: `Ok(None)` no resolution, but 'typed-query'
/// there was none. Such a call will still not get `AuthorizedCall` (see `answer_for`),
/// and R03 translates built-in tools into `registerTool` with full argument.
/// `write`/`write_note` without argument and digest — refusal: they have no legacy paths.
fn requested_write(request: &GateRequest) -> Result<Option<RequestedCall>, String> {
    if !writes_content(&request.tool) {
        return Ok(None);
    }
    let Some(path) = request.path.as_deref() else {
        return Ok(None);
    };
    if request.tool == "edit" && request.argument.is_none() && request.content_digest.is_none() {
        return Ok(None);
    }
    let (Some(argument), Some(claimed)) = (
        request.argument.as_deref(),
        request.content_digest.as_deref(),
    ) else {
        let reason = if request.content_digest.is_none() {
            format!(
                "write_without_content_digest: `{}` with path `{path}` came without a content digest; a path alone does not say what will be written",
                request.tool
            )
        } else {
            format!(
                "write_without_argument: `{}` with path `{path}` came without its argument",
                request.tool
            )
        };
        return Err(reason);
    };
    let claimed = ContentDigest::parse(claimed)
        .map_err(|error| format!("malformed_content_digest: {error}"))?;
    RequestedCall::new(
        request.tool.clone(),
        Some(path.to_owned()),
        argument.as_bytes().to_vec(),
        &claimed,
    )
    .map(Some)
    .map_err(|error| format!("content_digest_mismatch: {error}"))
}

fn read_request(reader: &mut BufReader<UnixStream>) -> io::Result<ReadOutcome> {
    let mut frame = Vec::new();
    let read = reader
        .by_ref()
        .take(MAX_FRAME_BYTES as u64 + 1)
        .read_until(b'\n', &mut frame)?;
    if read == 0 {
        return Ok(ReadOutcome::Eof);
    }
    if frame.len() > MAX_FRAME_BYTES {
        return Ok(ReadOutcome::Refused(
            RefusalCode::OversizeFrame,
            format!("frame exceeds {MAX_FRAME_BYTES} bytes"),
        ));
    }
    if !frame.ends_with(b"\n") {
        return Ok(ReadOutcome::Refused(
            RefusalCode::MalformedJson,
            "frame ended before its newline".to_owned(),
        ));
    }
    frame.pop();
    let text = match String::from_utf8(frame) {
        Ok(text) => text,
        Err(_) => {
            return Ok(ReadOutcome::Refused(
                RefusalCode::MalformedJson,
                "frame is not UTF-8".to_owned(),
            ));
        }
    };
    Ok(match parse_request(&text) {
        Ok(request) => ReadOutcome::Request(request),
        Err((code, message)) => ReadOutcome::Refused(code, message),
    })
}

fn parse_request(text: &str) -> Result<GateRequest, (RefusalCode, String)> {
    let value: serde_json::Value = serde_json::from_str(text).map_err(|error| {
        (
            RefusalCode::MalformedJson,
            format!("not valid JSON: {error}"),
        )
    })?;
    let Some(object) = value.as_object() else {
        return Err((
            RefusalCode::MalformedJson,
            "frame is not a JSON object".to_owned(),
        ));
    };
    let extra = object.keys().find(|key| {
        !matches!(
            key.as_str(),
            "kind" | "tool" | "parent_tool_call_id" | "path" | "argument" | "content_digest"
        )
    });
    if let Some(field) = extra {
        return Err((
            RefusalCode::UnexpectedField,
            format!("unexpected field `{field}`"),
        ));
    }
    let kind = object
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| (RefusalCode::Schema, "frame has no string `kind`".to_owned()))?;
    if kind != "tool_call" {
        return Err((RefusalCode::UnknownKind, format!("unknown kind `{kind}`")));
    }
    serde_json::from_str(text).map_err(|error| (RefusalCode::Schema, error.to_string()))
}

fn write_answer(writer: &mut UnixStream, answer: &GateAnswer) -> io::Result<()> {
    let line = serde_json::to_vec(answer).map_err(io::Error::other)?;
    writer.write_all(&[line.as_slice(), b"\n"].concat())?;
    Ok(())
}
