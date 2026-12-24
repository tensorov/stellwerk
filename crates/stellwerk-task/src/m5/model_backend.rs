//! # Backend model: the path goes to an OpenAI-compatible service with the host
//!
//! The sandbox has no network, so it communicates only with `model.sock`; the host goes online.
//! The token here is not read or printed: it is substituted `TokenProxy`, and the backend sees
//! only the ready response — so the value remains in one place.

use serde::Deserialize;

use super::http_wire::BaseUrl;
use super::model_transport::{
    BackendError, Frame, MeasuredTurn, ModelBackend, TokenUsage, ToolDef, TurnMessage, TurnRequest,
    TurnTimings,
};
use super::secrets::{ProxyRequest, TokenProxy};

/// The running backend: the address and model are set during assembly, the token lives in the proxy.
#[derive(Debug, Clone)]
pub struct HttpBackend {
    base: BaseUrl,
    model: String,
    token: TokenProxy,
}

impl HttpBackend {
    /// Assembly checks the address immediately: incorrect scheme or open HTTP outside loopback — refusal
    /// before the first step, not after the token has already left.
    pub fn new(base_url: &str, model_id: &str, token: TokenProxy) -> Result<Self, BackendError> {
        Ok(Self {
            base: BaseUrl::parse(base_url).map_err(refused)?,
            model: model_id.to_owned(),
            token,
        })
    }

    /// The general path of the run: `None` An empty package does not generate a key `tools`, because
    /// "Unknown package" and "intentionally empty" should not look like a sentence.
    fn send_measured(
        &self,
        messages: &[TurnMessage],
        tools: Option<&[ToolDef]>,
        max_tokens: Option<u64>,
        thinking: Option<bool>,
    ) -> Result<MeasuredTurn, BackendError> {
        let turns: Vec<serde_json::Value> = messages.iter().map(message_json).collect();
        let mut body = serde_json::json!({
            "model": self.model,
            "messages": turns,
            "stream": false,
        });
        if let Some(max_tokens) = max_tokens {
            if max_tokens == 0 {
                return Err(refused("max_tokens must be positive"));
            }
            body["max_tokens"] = serde_json::Value::from(max_tokens);
        }
        if let Some(thinking) = thinking {
            // llama.cpp's OpenAI-compatible Qwen template accepts this switch.
            // It is used only for the contract's final one-word answer so
            // hidden reasoning cannot spend the episode's remaining K_out.
            body["chat_template_kwargs"] = serde_json::json!({
                "enable_thinking": thinking,
            });
        }
        if let Some(tools) = tools.filter(|tools| !tools.is_empty()) {
            body["tools"] = serde_json::Value::Array(
                tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "type": "function",
                            "function": {
                                "name": tool.name,
                                "description": tool.description,
                                "parameters": tool.parameters,
                            },
                        })
                    })
                    .collect(),
            );
        }
        let body = body.to_string();
        let (authority, path) = (self.base.authority(), self.base.path("/chat/completions"));
        let request = ProxyRequest::new(
            "POST",
            &authority,
            &path,
            Some("application/json"),
            Some(&body),
        )
        .map_err(|why| refused(format!("request refused: {why}")))?;
        let response = self
            .token
            .send(request, |wire| self.base.exchange(wire))
            .map_err(|why| refused(format!("proxy refused: {why}")))?;
        if !(200..300).contains(&response.status) {
            return Err(refused(format!(
                "service answered {}: {}",
                response.status, response.body
            )));
        }
        parse(&response.body)
    }
}

impl ModelBackend for HttpBackend {
    fn turn(&self, messages: &[TurnMessage]) -> Result<Vec<Frame>, BackendError> {
        self.send_measured(messages, None, None, None)
            .map(|measured| measured.frames)
    }

    fn turn_request(&self, request: &TurnRequest) -> Result<Vec<Frame>, BackendError> {
        self.send_measured(
            &request.messages,
            request.tools.as_deref(),
            None,
            request.thinking,
        )
        .map(|measured| measured.frames)
    }

    fn turn_measured(&self, request: &TurnRequest) -> Result<MeasuredTurn, BackendError> {
        self.send_measured(
            &request.messages,
            request.tools.as_deref(),
            None,
            request.thinking,
        )
    }

    fn turn_measured_budget(
        &self,
        request: &TurnRequest,
        max_tokens: u64,
    ) -> Result<MeasuredTurn, BackendError> {
        self.send_measured(
            &request.messages,
            request.tools.as_deref(),
            Some(max_tokens),
            request.thinking,
        )
    }
}

/// Message in the form of OpenAI: role defines the format, empty `tool_calls` does not generate a key,
/// and the call arguments leave the string JSON.
fn message_json(message: &TurnMessage) -> serde_json::Value {
    match message {
        TurnMessage::System { text } => serde_json::json!({
            "role": "system",
            "content": text,
        }),
        TurnMessage::User { text } => serde_json::json!({
            "role": "user",
            "content": text,
        }),
        TurnMessage::Assistant { text, tool_calls } => {
            let mut rendered = serde_json::json!({
                "role": "assistant",
                "content": text,
            });
            if !tool_calls.is_empty() {
                rendered["tool_calls"] = serde_json::Value::Array(
                    tool_calls
                        .iter()
                        .map(|call| {
                            serde_json::json!({
                                "id": call.id,
                                "type": "function",
                                "function": {
                                    "name": call.name,
                                    "arguments": call.arguments.to_string(),
                                },
                            })
                        })
                        .collect(),
                );
            }
            rendered
        }
        TurnMessage::Tool {
            tool_call_id,
            text,
            is_error,
            ..
        } => {
            let content = if *is_error {
                format!("<tool_error>{text}</tool_error>")
            } else {
                text.clone()
            };
            serde_json::json!({
                "role": "tool",
                "tool_call_id": tool_call_id,
                "content": content,
            })
        }
    }
}

/// Parsing the response: text and/or calls, plus token accounting and timing, if the service has it
/// reported. No frame — refusal, not a blank run: proxy would have added `done`, and
/// «model remained silent» would be indistinguishable from «service did not respond». Partial account block —
/// refusal, not zero addition.
fn parse(body: &str) -> Result<MeasuredTurn, BackendError> {
    #[derive(Deserialize)]
    struct Response {
        choices: Vec<Choice>,
        usage: Option<serde_json::Value>,
        timings: Option<serde_json::Value>,
    }
    #[derive(Deserialize)]
    struct Choice {
        message: Message,
        #[serde(default)]
        finish_reason: Option<String>,
    }
    #[derive(Deserialize)]
    struct Message {
        content: Option<String>,
        #[serde(default)]
        tool_calls: Vec<Call>,
    }
    #[derive(Deserialize)]
    struct Call {
        id: String,
        function: Function,
    }
    #[derive(Deserialize)]
    struct Function {
        name: String,
        arguments: String,
    }

    let response: Response = serde_json::from_str(body)
        .map_err(|why| refused(format!("response is not json: {why}")))?;
    let choice = response
        .choices
        .into_iter()
        .next()
        .ok_or_else(|| refused("response carries no choices"))?;
    let finish_reason = choice.finish_reason;
    let mut frames = Vec::new();
    if let Some(text) = choice.message.content.filter(|text| !text.is_empty()) {
        frames.push(Frame::Text { text });
    }
    for call in choice.message.tool_calls {
        let input = serde_json::from_str(&call.function.arguments).map_err(|why| {
            refused(format!(
                "arguments of `{}` are not json: {why}",
                call.function.name
            ))
        })?;
        frames.push(Frame::ToolCall {
            id: call.id,
            name: call.function.name,
            input,
        });
    }
    if frames.is_empty() && finish_reason.as_deref() != Some("length") {
        return Err(refused(
            "response carries neither text nor tool calls: an empty turn is not an answer",
        ));
    }
    Ok(MeasuredTurn {
        frames,
        usage: parse_usage(response.usage.as_ref())?,
        timings: parse_timings(response.timings.as_ref())?,
        finish_reason,
    })
}

/// OpenAI `usage`: `prompt_tokens` and `completion_tokens` required to be whole and non-negative.
fn parse_usage(value: Option<&serde_json::Value>) -> Result<Option<TokenUsage>, BackendError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .ok_or_else(|| refused("`usage` block is not an object"))?;
    let prompt_tokens = token_field(object, "usage", "prompt_tokens")?;
    let completion_tokens = token_field(object, "usage", "completion_tokens")?;
    Ok(Some(TokenUsage {
        prompt_tokens,
        completion_tokens,
    }))
}

/// llama.cpp `timings`: `prompt_ms` and `predicted_ms` required to be final and non-negative.
fn parse_timings(value: Option<&serde_json::Value>) -> Result<Option<TurnTimings>, BackendError> {
    let Some(value) = value else {
        return Ok(None);
    };
    let object = value
        .as_object()
        .ok_or_else(|| refused("`timings` block is not an object"))?;
    let prompt_ms = timing_field(object, "timings", "prompt_ms")?;
    let predicted_ms = timing_field(object, "timings", "predicted_ms")?;
    Ok(Some(TurnTimings {
        prompt_ms,
        predicted_ms,
    }))
}

fn token_field(
    object: &serde_json::Map<String, serde_json::Value>,
    block: &str,
    field: &str,
) -> Result<u64, BackendError> {
    object
        .get(field)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| refused(format!("`{block}` lacks non-negative integer `{field}`")))
}

fn timing_field(
    object: &serde_json::Map<String, serde_json::Value>,
    block: &str,
    field: &str,
) -> Result<f64, BackendError> {
    object
        .get(field)
        .and_then(serde_json::Value::as_f64)
        .filter(|value| value.is_finite() && *value >= 0.0)
        .ok_or_else(|| refused(format!("`{block}` lacks non-negative finite `{field}`")))
}

fn refused(message: impl Into<String>) -> BackendError {
    BackendError {
        message: message.into(),
    }
}
