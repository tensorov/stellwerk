//! # Scheduler channel
//!
//! Planning does not execute anything: the model returns text. Therefore, there is neither
//! sandbox nor gate -- they are needed where there is an effect (Build), not where there is only
//! words. The same path is followed as in Build: application in `model.sock`, proxy substitutes
//! token, backend talks with the service.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use crate::host_model::{HostModel, HostModelError, ModelConfig};

/// Threshold of one run. Not 'by any chance': without it, the silent service would hold TUI
/// forever, and the person would not distinguish between 'model thinks' and 'channel died'.
const TURN_TIMEOUT: Duration = Duration::from_secs(120);

/// Why there is no plan. Six states, because 'service refusal', 'empty response' and
/// "The tool is where they weren't given" — different things require different actions.
#[derive(Debug)]
pub enum PlannerError {
    /// Configuration or proxy didn't get together.
    Model(HostModelError),
    /// Socket didn't open.
    Channel(String),
    /// Service responded with a refusal.
    Refused { code: String, message: String },
    /// Model requested a tool. Planner didn't give them, so the route is wrong.
    UnexpectedTool,
}

impl fmt::Display for PlannerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Model(why) => write!(f, "{why}"),
            Self::Channel(why) => write!(f, "model channel: {why}"),
            Self::Refused { code, message } => {
                write!(f, "service refused ({code}): {message}")
            }
            Self::UnexpectedTool => {
                write!(f, "model asked for a tool the planner never offered")
            }
        }
    }
}

impl std::error::Error for PlannerError {}

/// Planner: one question — one step.
pub struct PlannerHost {
    model: HostModel,
}

impl PlannerHost {
    pub fn prepare(
        config: ModelConfig,
        scratch: &Path,
        visible: &[PathBuf],
    ) -> Result<Self, PlannerError> {
        Ok(Self {
            model: HostModel::prepare(config, scratch, visible).map_err(PlannerError::Model)?,
        })
    }

    pub fn socket(&self) -> &Path {
        self.model.socket()
    }

    /// Order: first connection, then proxy. If there is no socket, refusal comes here and
    /// the service flow does not start - otherwise it would remain hanging in `accept`.
    pub fn ask(&self, prompt: &str) -> Result<String, PlannerError> {
        let stream = UnixStream::connect(self.model.socket())
            .map_err(|why| PlannerError::Channel(format!("connect: {why}")))?;
        stream
            .set_read_timeout(Some(TURN_TIMEOUT))
            .map_err(|why| PlannerError::Channel(format!("timeout: {why}")))?;
        // The proxy serves one connection per call and is blocked, so the flow goes
        // towards from a separate thread. `scope` It waits for it until return: `done`
        // It is recorded before the caller sees the text.
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let _ = self.model.serve_once();
            });
            let mut writer = stream
                .try_clone()
                .map_err(|why| PlannerError::Channel(format!("clone: {why}")))?;
            let request = turn_frame(prompt);
            writer
                .write_all(format!("{request}\n").as_bytes())
                .map_err(|why| PlannerError::Channel(format!("write: {why}")))?;
            writer
                .flush()
                .map_err(|why| PlannerError::Channel(format!("flush: {why}")))?;
            read_reply(stream)
        })
    }
}

/// Frame of the planner's journey. `tools: []` — it's a conscious 'no tools', not the absence
/// Fields: otherwise the planner would be indistinguishable from the legacy client with an unknown set.
fn turn_frame(prompt: &str) -> Value {
    serde_json::json!({
        "kind": "turn",
        "tools": [],
        "messages": [{ "role": "user", "text": prompt }],
    })
}

fn read_reply(stream: UnixStream) -> Result<String, PlannerError> {
    let mut text = String::new();
    for line in BufReader::new(stream).lines() {
        let line = line.map_err(|why| PlannerError::Channel(format!("read: {why}")))?;
        let frame: Value = serde_json::from_str(&line)
            .map_err(|why| PlannerError::Channel(format!("frame: {why}")))?;
        match frame.get("kind").and_then(Value::as_str) {
            Some("text") => {
                if let Some(part) = frame.get("text").and_then(Value::as_str) {
                    text.push_str(part);
                }
            }
            Some("tool_call") => return Err(PlannerError::UnexpectedTool),
            Some("error") => {
                let named = |key: &str| {
                    frame
                        .get(key)
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            PlannerError::Channel(format!("error frame without `{key}`"))
                        })
                };
                return Err(PlannerError::Refused {
                    code: named("code")?,
                    message: named("message")?,
                });
            }
            Some("done") => break,
            _ => {}
        }
    }
    // Only the response reaches here, cut short without refusal: the backend does not allow an empty journey.
    // This is a defect of the protocol, not a property of the model, therefore `Channel`, not 'empty plan'.
    if text.trim().is_empty() {
        return Err(PlannerError::Channel(
            "answer ended without text and without an error".to_owned(),
        ));
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::{read_reply, turn_frame};
    use crate::planner_host::PlannerError;
    use serde_json::json;
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    /// Scheduler doesn't silence about tools: the frame carries an explicit empty set, so
    /// «no tools» differs from legacy client, which didn't name them.
    #[test]
    fn the_planner_sends_an_explicit_empty_tool_set() {
        let frame = turn_frame("goal: add a test");
        assert_eq!(frame["kind"], json!("turn"));
        assert_eq!(frame["tools"], json!([]));
        assert_eq!(frame["messages"][0]["role"], json!("user"));
        assert_eq!(frame["messages"][0]["text"], json!("goal: add a test"));
    }

    /// `tool_call` remains an error: the tool not offered — wrong path,
    /// rather than the frame which can be skipped.
    #[test]
    fn a_tool_call_is_still_unexpected() {
        let (reader, mut writer) = UnixStream::pair().expect("socket pair");
        writer
            .write_all(
                b"{\"kind\":\"tool_call\",\"id\":\"call-1\",\"name\":\"bash\",\"input\":{}}\n",
            )
            .expect("frame written");
        writer.flush().expect("frame sent");
        drop(writer);
        let refused = read_reply(reader).expect_err("tool_call is not text");
        assert!(
            matches!(refused, PlannerError::UnexpectedTool),
            "{refused:?}"
        );
    }
}
