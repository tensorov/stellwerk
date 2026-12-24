//! Audit: verify the manifest against the live server — packet-08, verify in 09, transport in 09b.
//!
//! Shove transport-independent and remains sync (`&mut self`): M0 does not pull async-client,
//! but tests should not raise live MCP-process. Transport is generalized over `<R: BufRead, W: Write>`,
//! therefore the same code runs and on `&[u8]` in memory, and on `ChildStdout` server.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use rmcp::model::{ListToolsResult, ProtocolVersion};
use serde_json::{json, Value};

use crate::model::{Module, ModuleKind};

/// Prod-budget for one tool; tests inject 50 ms (packet-08, Context).
pub const AUDIT_TIMEOUT_MS: u64 = 10_000;

#[derive(Debug, thiserror::Error)]
pub enum AuditError {
    /// Plug for RED-packet: real stdio/rmcp transport comes in packet-09b.
    #[error("audit not implemented (packet-09b)")]
    NotImplemented,
    /// The module has none `command` — is not the same as «server did not start».
    #[error("module {0} has no command")]
    NoCommand(String),
    #[error("failed to spawn MCP server")]
    Spawn,
    /// Session did not provide a usable response; the reason must be named, otherwise «server did not
    /// start» and «server did not respond» become the same diagnosis.
    #[error("mcp session gave no usable answer: {0}")]
    NoAnswer(&'static str),
    /// `args` — not a JSON document: it's a defect from the caller, not a server response.
    #[error("tool arguments are not a JSON document")]
    BadArguments,
    /// Budget is not specified. Zero is not 'unlimited' or 'all by timeout': the absence
    /// of budget must be visible, otherwise silent refusal is indistinguishable from server refusal.
    #[error("audit timeout budget is zero")]
    NoBudget,
    #[error("audit io: {0}")]
    Io(#[from] std::io::Error),
}

/// Transport-independent audit stitch.
pub trait McpProbe {
    /// `tools/list` — the names are exactly those that the server sends.
    fn list_tools(&mut self) -> Result<Vec<String>, AuditError>;
    /// `tools/call` with `{}` as invalid-args crash (Q3): valid JSON-RPC response itself
    /// Self-verification of invocability — argument validation is done by the server.
    fn call_tool(&mut self, name: &str, args: &str) -> Result<CallOutcome, AuditError>;
}

/// Output of one `tools/call`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome {
    Result(serde_json::Value),
    /// JSON-RPC error — tool is alive (Q3), not_invocable does not include it.
    Error(serde_json::Value),
    Timeout,
    Malformed,
}

/// Report for one module; empty vectors = "all matched" (exit 0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditReport {
    /// Declared in the manifest, not present on the server.
    pub missing_in_server: Vec<String>,
    /// Present on the server, not declared in the manifest.
    pub extra_in_server: Vec<String>,
    /// Claimed, present, but not called (timeout / broken response).
    pub not_invocable: Vec<String>,
    /// `kind = skill`: Audit is deferred, spawn did not occur.
    pub skill_skipped: bool,
}

/// Exact-set name verification + callability of each claimed tool.
///
/// `timeout_ms` — The same budget that the probe received during assembly: zero budget
/// Rejected because "no budget" and "all by timeout" are different diagnoses.
pub fn audit_manifest(
    tools: &[String],
    probe: &mut dyn McpProbe,
    timeout_ms: u64,
) -> Result<AuditReport, AuditError> {
    if timeout_ms == 0 {
        return Err(AuditError::NoBudget);
    }
    let server_tools = probe.list_tools()?;

    let missing_in_server: Vec<String> = tools
        .iter()
        .filter(|name| !server_tools.contains(name))
        .cloned()
        .collect();
    let extra_in_server: Vec<String> = server_tools
        .iter()
        .filter(|name| !tools.contains(name))
        .cloned()
        .collect();

    let mut not_invocable = Vec::new();
    for name in tools.iter().filter(|name| server_tools.contains(*name)) {
        // Probe with invalid arguments (Q3): a valid JSON-RPC response by itself
        // proves callability and argument validation makes the server.
        let outcome = probe.call_tool(name, "{}")?;
        if matches!(outcome, CallOutcome::Timeout | CallOutcome::Malformed) {
            not_invocable.push(name.clone());
        }
    }

    Ok(AuditReport {
        missing_in_server,
        extra_in_server,
        not_invocable,
        // This show serves only `kind = mcp`; skill pass sets audit_module.
        skill_skipped: false,
    })
}

// ── transport ───────────────────────────────────────────────────────────────

/// What gave one exchange. Three states are not interchangeable: converter server, expired
/// budget and unreadable stream are distinguishable and in status, and in evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpcAnswer {
    /// Converter on requested `id` — with `result` or with `error`.
    Answered(Value),
    /// Budget expired: server is silent. This is not 'server did not respond' — this is 'we stopped waiting'.
    TimedOut,
    /// Flow closed, sent non-JSON or stuck at the boundary of read messages:
    ///  cropping is broken, callability is not proven.
    Unreadable,
}

fn write_message<W: Write>(writer: &mut W, line: &str) -> Result<(), AuditError> {
    writer.write_all(line.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

/// Read line by line until the envelope on `id`; notifications are skipped.
///
/// `MAX_SKIPPED` Limits the number of read messages: MCP stdio — this
/// newline-delimited JSON, and the server with broken cropping should be cut off,
/// and not spin the provocative endlessly (precedent - `cmd_measure::read_response`).
fn read_response<R: BufRead>(reader: &mut R, id: u64) -> RpcAnswer {
    const MAX_SKIPPED: usize = 64;
    let mut line = String::new();
    for _ in 0..MAX_SKIPPED {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return RpcAnswer::Unreadable,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            return RpcAnswer::Unreadable;
        };
        if value.get("id").and_then(Value::as_u64) == Some(id) {
            return RpcAnswer::Answered(value);
        }
    }
    RpcAnswer::Unreadable
}

/// A converter on which you can lean: timeout, non-JSON and empty stream - not «response».
fn answered(answer: RpcAnswer) -> Result<Value, AuditError> {
    match answer {
        RpcAnswer::Answered(value) => Ok(value),
        RpcAnswer::TimedOut => Err(AuditError::NoAnswer("budget expired before the answer")),
        RpcAnswer::Unreadable => Err(AuditError::NoAnswer("closed stream, non-JSON, bad framing")),
    }
}

/// Synchronous JSON-RPC audit transport over an arbitrary pair reader/writer.
///
/// Generalization `<R: BufRead, W: Write>` — the same as in `cmd_measure::run_session` and that
/// the same reason: `tests/audit_transport.rs` runs full cycle on `&[u8]` in memory, without
/// process, but the collector gathers the same structure on `ChildStdout`/`ChildStdin`.
pub struct Rpc<R: BufRead, W: Write> {
    /// `None` only for a time, while the reader lives in their flow of waiting.
    reader: Option<R>,
    writer: W,
    next_id: u64,
    timeout_ms: u64,
    /// Server that produced this pair: without it, audit would leave zombies on every run.
    child: ChildGuard,
}

impl<R: BufRead + Send + 'static, W: Write> Rpc<R, W> {
    pub fn new(reader: R, writer: W, timeout_ms: u64) -> Self {
        Self {
            reader: Some(reader),
            writer,
            next_id: 1,
            timeout_ms,
            child: ChildGuard(None),
        }
    }

    fn with_child(mut self, child: Child) -> Self {
        self.child = ChildGuard(Some(child));
        self
    }

    /// MCP handshake: `initialize`, then `notifications/initialized`.
    ///
    /// Response with `error` here — handshake failure, not "response without result": continue
    /// session after it cannot be continued, and silently pretending everything is fine would be lying.
    pub fn handshake(&mut self) -> Result<(), AuditError> {
        let params = json!({
            "protocolVersion": ProtocolVersion::V_2024_11_05.as_str(),
            "capabilities": {},
            "clientInfo": {"name": "stellwerk", "version": env!("CARGO_PKG_VERSION")},
        });
        let init = answered(self.request("initialize", &params)?)?;
        if init.get("result").is_none() {
            return Err(AuditError::NoAnswer(
                "initialize returned an error envelope",
            ));
        }
        write_message(
            &mut self.writer,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        )
    }

    /// One exchange: write the request and wait for the response `id` no longer than the budget.
    ///
    /// Waiting lives in a separate thread, and the budget is injected number in it.
    /// After timeout, the reader remains in that thread: the thread no longer counts its
    /// requests, so the next exchange clearly fails instead of guessing who's response.
    pub fn request(&mut self, method: &str, params: &Value) -> Result<RpcAnswer, AuditError> {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        write_message(&mut self.writer, &line.to_string())?;
        let Some(mut reader) = self.reader.take() else {
            return Err(AuditError::NoAnswer("reader is parked after a timeout"));
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let answer = read_response(&mut reader, id);
            let _ = tx.send((answer, reader));
        });
        match rx.recv_timeout(Duration::from_millis(self.timeout_ms)) {
            Err(RecvTimeoutError::Timeout) => Ok(RpcAnswer::TimedOut),
            Err(RecvTimeoutError::Disconnected) => Err(AuditError::NoAnswer("reader died")),
            Ok((answer, reader)) => {
                self.reader = Some(reader);
                Ok(answer)
            }
        }
    }
}

impl Rpc<BufReader<ChildStdout>, ChildStdin> {
    /// Live transport: raise `command` module and communicate with it via stdio.
    pub fn spawn(command: &str, timeout_ms: u64) -> Result<Self, AuditError> {
        let mut child = Command::new(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => AuditError::Spawn,
                _ => AuditError::Io(e),
            })?;
        let (stdin, stdout) = child
            .stdin
            .take()
            .zip(child.stdout.take())
            .ok_or(AuditError::NoAnswer("child pipes unavailable"))?;
        Ok(Self::new(BufReader::new(stdout), stdin, timeout_ms).with_child(child))
    }

    fn shutdown(&mut self) {
        self.child.reap();
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    /// Terminate the process: `kill`, then `wait`. Exactly `wait` removes the entry from the table
    /// processes, and only one `kill` would leave a zombie until the end of the parent's life.
    ///
    /// `kill`, and not EOF: `writer` cannot release from `drop`, and `wait` rose before its release
    /// would be in deadlock — the server would wait for EOF, the parent would wait for the server. `Child::kill` there is in std
    /// therefore reap remains time-bound and a stalled server will not suspend audit.
    fn reap(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ChildGuard {
    /// Warranty on every early release, including `?` in the calling code: `Child` in std it does not do
    /// nor `kill`, no `wait` when drop, therefore without this zombie would live until the end of the process.
    fn drop(&mut self) {
        self.reap();
    }
}

impl<R: BufRead + Send + 'static, W: Write> McpProbe for Rpc<R, W> {
    fn list_tools(&mut self) -> Result<Vec<String>, AuditError> {
        let envelope = answered(self.request("tools/list", &json!({}))?)?;
        // Convert without `result` — this is not an empty list of tors: different states are obliged
        // to have different diagnoses, otherwise «server is silent» becomes «tors are none».
        let result = envelope
            .get("result")
            .cloned()
            .ok_or(AuditError::NoAnswer("tools/list carries no result"))?;
        let list: ListToolsResult = serde_json::from_value(result)
            .map_err(|_| AuditError::NoAnswer("tools/list is not a tools list"))?;
        Ok(list
            .tools
            .into_iter()
            .map(|tool| tool.name.into_owned())
            .collect())
    }

    fn call_tool(&mut self, name: &str, args: &str) -> Result<CallOutcome, AuditError> {
        let arguments: Value = serde_json::from_str(args).map_err(|_| AuditError::BadArguments)?;
        let params = json!({"name": name, "arguments": arguments});
        let envelope = match self.request("tools/call", &params)? {
            RpcAnswer::TimedOut => return Ok(CallOutcome::Timeout),
            RpcAnswer::Unreadable => return Ok(CallOutcome::Malformed),
            RpcAnswer::Answered(envelope) => envelope,
        };
        Ok(match (envelope.get("result"), envelope.get("error")) {
            (Some(result), _) => CallOutcome::Result(result.clone()),
            (_, Some(error)) => CallOutcome::Error(error.clone()),
            // No `result`, no `error`: answer is yes, callability is not proven (Q3).
            (None, None) => CallOutcome::Malformed,
        })
    }
}

// ── module-level audit ──────────────────────────────────────────────────────

/// Audit of one module: `kind = skill` → skip, `kind = mcp` → spawn + check.
///
/// Match by `ModuleKind` full: a new view of the module should not silently leave under audit.
pub fn audit_module(
    module: &Module,
    _root: &Path,
    timeout_ms: u64,
) -> Result<AuditReport, AuditError> {
    match module.kind {
        ModuleKind::Skill => Ok(AuditReport {
            missing_in_server: vec![],
            extra_in_server: vec![],
            not_invocable: vec![],
            skill_skipped: true,
        }),
        ModuleKind::Mcp => {
            // Module name in the signature is missing, a `NoCommand` module is required: identifiable
            // module source — unique identifier, which gives `Module`.
            let command = module
                .command
                .as_deref()
                .ok_or_else(|| AuditError::NoCommand(format!("{:?}", module.source)))?;
            let mut probe = Rpc::spawn(command, timeout_ms)?;
            probe.handshake()?;
            let report = audit_manifest(&module.tools, &mut probe, timeout_ms)?;
            probe.shutdown();
            Ok(report)
        }
    }
}

// ── tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModulesFile;
    use serde_json::json;

    /// Test budget: 50 ms instead of prod-10-seconds, to have timeout observable.
    const TEST_TIMEOUT_MS: u64 = 50;

    /// Probe-fake: server returns the specified list of names, on `tools/call` — specified source
    /// (default successful result). No hours in the shot: timeout is an outcome, not an expectation.
    struct FakeProbe {
        server_tools: Vec<String>,
        outcomes: Vec<(&'static str, CallOutcome)>,
    }

    impl FakeProbe {
        fn new(server_tools: &[&str]) -> Self {
            Self {
                server_tools: server_tools.iter().map(|s| (*s).to_owned()).collect(),
                outcomes: Vec::new(),
            }
        }

        fn outcome(mut self, name: &'static str, outcome: CallOutcome) -> Self {
            self.outcomes.push((name, outcome));
            self
        }
    }

    impl McpProbe for FakeProbe {
        fn list_tools(&mut self) -> Result<Vec<String>, AuditError> {
            Ok(self.server_tools.clone())
        }

        fn call_tool(&mut self, name: &str, _args: &str) -> Result<CallOutcome, AuditError> {
            match self.outcomes.iter().find(|(n, _)| *n == name) {
                Some((_, outcome)) => Ok(outcome.clone()),
                None => Ok(CallOutcome::Result(json!({}))),
            }
        }
    }

    fn audit(manifest: &[&str], mut probe: FakeProbe) -> Result<AuditReport, AuditError> {
        let tools: Vec<String> = manifest.iter().map(|s| (*s).to_owned()).collect();
        audit_manifest(&tools, &mut probe, TEST_TIMEOUT_MS)
    }

    #[test]
    fn audit_exact_match_reports_no_failures() {
        let r = audit(&["a", "b", "c"], FakeProbe::new(&["a", "b", "c"])).expect("must report");
        assert!(r.missing_in_server.is_empty() && r.extra_in_server.is_empty());
        assert!(r.not_invocable.is_empty());
        assert!(!r.skill_skipped, "mcp audit is not skipped");
    }

    #[test]
    fn audit_missing_in_server_names_manifest_only_tool() {
        let r = audit(&["a", "b", "c"], FakeProbe::new(&["a", "b"])).expect("must report");
        assert_eq!(r.missing_in_server, vec!["c".to_owned()]);
    }

    #[test]
    fn audit_extra_in_server_names_server_only_tool() {
        let r =
            audit(&["a", "b", "c"], FakeProbe::new(&["a", "b", "c", "d"])).expect("must report");
        assert_eq!(r.extra_in_server, vec!["d".to_owned()]);
    }

    #[test]
    fn audit_not_invocable_on_timeout() {
        let p = FakeProbe::new(&["a", "b", "c"]).outcome("c", CallOutcome::Timeout);
        let r = audit(&["a", "b", "c"], p).expect("must report");
        assert_eq!(r.not_invocable, vec!["c".to_owned()]);
    }

    #[test]
    fn audit_not_invocable_on_malformed_answer() {
        let p = FakeProbe::new(&["a", "b", "c"]).outcome("b", CallOutcome::Malformed);
        let r = audit(&["a", "b", "c"], p).expect("must report");
        assert_eq!(r.not_invocable, vec!["b".to_owned()]);
    }

    #[test]
    fn audit_jsonrpc_error_is_still_invocable() {
        // Q3: invalid-args probe is terminated with an error, not silence - tool is alive.
        let p = FakeProbe::new(&["a"]).outcome("a", CallOutcome::Error(json!({"code": -32602})));
        let r = audit(&["a"], p).expect("must report");
        assert!(r.not_invocable.is_empty(), "JSON-RPC error = invocable");
    }

    const SKILL_TOML: &str = r#"
[registry.calibration]
tokens_per_byte = 0.5
measured_at = "2026-01-01T00:00:00Z"

[module.notes]
kind = "skill"
source = { npm = "@scope/notes", version = "1.0.0" }
"#;

    #[test]
    fn audit_skill_module_is_skipped_without_spawn() {
        let mf = ModulesFile::from_toml_str(SKILL_TOML).expect("fixture must parse");
        let r = audit_module(&mf.module["notes"], Path::new("."), TEST_TIMEOUT_MS)
            .expect("skill is deferred, not an error");
        assert!(r.skill_skipped, "skill audit deferred");
        assert!(r.missing_in_server.is_empty() && r.not_invocable.is_empty());
    }

    #[test]
    fn audit_timeout_budget_is_injected_not_hardcoded() {
        // 50 ms in test and 10_000 ms in production - different numbers: hardcoded default in the shot
        // Silent would sink the test budget, so both values are fixed.
        assert_eq!(
            AUDIT_TIMEOUT_MS, 10_000,
            "prod default is pinned by the packet"
        );
        let r = audit(&["a"], FakeProbe::new(&["a"])).expect("must report under injected budget");
        assert!(r.not_invocable.is_empty());
    }

    #[test]
    fn audit_empty_manifest_and_empty_server_pass_vacuously() {
        let r = audit(&[], FakeProbe::new(&[])).expect("nothing declared, nothing to fail");
        assert!(r.missing_in_server.is_empty() && r.extra_in_server.is_empty());
        assert!(r.not_invocable.is_empty() && !r.skill_skipped);
    }
}
