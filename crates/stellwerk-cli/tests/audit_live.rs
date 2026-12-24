//! End-to-end acceptance `stellwerk module audit`Real binary, real child
//! Process-server, real stdio-frame, real return-code.
//!
//! `tests/audit_transport.rs` Runs the same transport into memory, but unit tests don't know about CLI. This is exactly what's missing: spawn, report, and code.
//! `cmd_audit` Runs the same transport into memory, but unit tests don't know about CLI. This is exactly what's missing: spawn, report, and code.
//! Return. Fixture "MCP server" - sh script in tempdir: no third file in repository, no new dependency.
//! Test budget: 50 ms instead of prod-10-seconds (packet-08), otherwise no timeout observed.

use std::path::{Path, PathBuf};
use std::process::Output;
use std::sync::OnceLock;

use stellwerk_registry::cli::{audit, CliAuditError, NameArgs};
use stellwerk_registry::cmd_audit::AuditError;

/// Test session: 50 ms instead of prod-10-seconds (packet-08), otherwise no timeout observed.
const TEST_BUDGET_MS: u64 = 50;

/// Manifest with one MCP module `fixture`; `__COMMAND__` and `__TOOLS__` it inserts tests.
const MODULES_TOML: &str = r#"
[registry.calibration]
tokens_per_byte = 0.2
measured_at = "2026-01-01T00:00:00Z"

[module.fixture]
kind = "mcp"
source = { git = "https://example.com/fixture", rev = "v1" }
command = "__COMMAND__"
tools = [__TOOLS__]
"#;

/// Manifest with one skill module: no server should be present.
const SKILL_MODULES_TOML: &str = r#"
[registry.calibration]
tokens_per_byte = 0.2
measured_at = "2026-01-01T00:00:00Z"

[module.notes]
kind = "skill"
source = { npm = "@scope/notes", version = "1.0.0" }
"#;

/// sh-«MCP server»: newline-delimited JSON-RPC on stdin, `id` echoing the request line.
/// `__TOOLS__` — JSON array of tools, `__CALL__` — response to `tools/call` (`: ` — silence).
const SERVER_SH: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"fixture","version":"0.0.1"}}}\n' "$id" ;;
    *'"method":"tools/list"'*) printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[__TOOLS__]}}\n' "$id" ;;
    *'"method":"tools/call"'*) __CALL__ ;;
  esac
done
"#;

/// Silent: keeps stdin open and does not respond to anything. This is "the server did not respond" — not the case.
/// The same as "the server responded, but the tool did not call".
const SERVER_SH_SILENT: &str = r#"#!/bin/sh
while IFS= read -r line; do
  :
done
"#;

/// Writes its PID to `__PIDFILE__` and exits with code 3, not responding to `initialize`. The file is needed
/// to distinguish reap from zombies: the record is in `/proc` There is no such thing in the end-to-end process.
/// The path is inserted into the script body because `Rpc::spawn` it calls `Command::new(command)` without
/// arguments.
const SERVER_SH_CRASH: &str = r#"#!/bin/sh
echo $$ > '__PIDFILE__'
exit 3
"#;

/// What the fixture can do: `Full` handles t1, t2, and calls; `Extra` — handles t1, t2, t9, and calls;
/// `CallMute` speaks only on `tools/call`; `Silent` does not answer at all.
#[derive(Clone, Copy)]
enum Answer {
    Full,
    Extra,
    CallMute,
    Silent,
}

/// Names of tools in TOML format — what the manifest declares.
fn toml_names(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(",")
}

/// The same names in JSON format MCP: each tool must have `inputSchema`.
fn tools_list_json(names: &[&str]) -> String {
    names
        .iter()
        .map(|name| format!(r#"{{"name":"{name}","inputSchema":{{"type":"object"}}}}"#))
        .collect::<Vec<_>>()
        .join(",")
}

/// Fixture catalog for one session. The name includes pid: two parallel runs (two copies of
/// repository) should not share one tempdir.
fn unique_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellwerk_audit_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("fixture dir");
    dir
}

/// The directory containing all fixture server variants. Scripts are written once per run,
/// and their output is handled by a separate thread: execve, written by the same thread,
/// returns ETXTBSY in ~3% cases (measured: 2109/64000 with 0 ms delay, 12/64000 with 1 ms delay),
/// while exec from another thread after writing — 0/1500. Therefore, the write and exec are
/// handled separately: no test execs the script that wrote it.
fn scripts_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir =
            std::env::temp_dir().join(format!("stellwerk_audit_scripts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scripts dir");
        let dir2 = dir.clone();
        let writer = std::thread::spawn(move || {
            let call = r#"printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[]}}\n' "$id""#;
            let variants = [
                (
                    "full.sh",
                    SERVER_SH
                        .replace("__TOOLS__", &tools_list_json(&["t1", "t2"]))
                        .replace("__CALL__", call),
                ),
                (
                    "extra.sh",
                    SERVER_SH
                        .replace("__TOOLS__", &tools_list_json(&["t1", "t2", "t9"]))
                        .replace("__CALL__", call),
                ),
                (
                    "mute.sh",
                    SERVER_SH
                        .replace("__TOOLS__", &tools_list_json(&["t1"]))
                        .replace("__CALL__", ":"),
                ),
                ("silent.sh", SERVER_SH_SILENT.to_owned()),
            ];
            for (name, script) in variants {
                let p = dir2.join(name);
                std::fs::write(&p, script).expect("write the fixture server");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mut perm = std::fs::metadata(&p).expect("stat").permissions();
                    perm.set_mode(0o755);
                    std::fs::set_permissions(&p, perm).expect("chmod +x");
                }
            }
        });
        writer.join().expect("fixture writer");
        dir
    })
}

fn server_path(answer: Answer) -> PathBuf {
    scripts_dir().join(match answer {
        Answer::Full => "full.sh",
        Answer::Extra => "extra.sh",
        Answer::CallMute => "mute.sh",
        Answer::Silent => "silent.sh",
    })
}

/// Record `modules.toml` for one MCP module `fixture`.
fn write_manifest(dir: &Path, command: &str, declared: &[&str]) {
    let manifest = MODULES_TOML
        .replace("__COMMAND__", command)
        .replace("__TOOLS__", &toml_names(declared));
    std::fs::write(dir.join("modules.toml"), manifest).expect("write modules.toml");
}

/// Run compiled binary into fixture directory: root is cwd, as in production.
fn run_cli(root: &Path, module: &str) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .current_dir(root)
        .args(["module", "audit", module])
        .output()
        .expect("run the built binary")
}

/// Same audit path inside the test, but with injected budget: production default of 10 seconds
/// Too slow for timeout scenario.
fn audit_in_process(root: &Path, module: &str) -> Result<(String, i32), CliAuditError> {
    audit(
        &NameArgs {
            name: Some(module.to_owned()),
        },
        root,
        TEST_BUDGET_MS,
    )
}

#[test]
fn manifest_matching_the_server_exits_zero_with_ok() {
    let dir = unique_dir("match");
    let server = server_path(Answer::Full);
    write_manifest(&dir, server.to_str().expect("utf8 path"), &["t1", "t2"]);

    let out = run_cli(&dir, "fixture");
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert_eq!(
        out.status.code(),
        Some(0),
        "exact match must exit 0: {out:?}"
    );
    assert!(stdout.contains("OK"), "empty report says OK: {stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extra_tool_in_server_exits_one_and_names_it() {
    let dir = unique_dir("extra");
    let server = server_path(Answer::Extra);
    write_manifest(&dir, server.to_str().expect("utf8 path"), &["t1", "t2"]);

    let out = run_cli(&dir, "fixture");
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert_eq!(
        out.status.code(),
        Some(1),
        "extra tool must exit 1: {out:?}"
    );
    assert!(
        stdout.contains("extra_in_server"),
        "list is named: {stdout}"
    );
    assert!(stdout.contains("t9"), "the extra tool is named: {stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_the_server_never_calls_is_not_invocable_and_exits_one() {
    let dir = unique_dir("mute_call");
    let server = server_path(Answer::CallMute);
    write_manifest(&dir, server.to_str().expect("utf8 path"), &["t1"]);

    let (report, code) =
        audit_in_process(&dir, "fixture").expect("silent call is a report, not an error");

    assert_eq!(code, 1, "an unanswerable tool must exit 1");
    assert!(report.contains("not_invocable"), "list is named: {report}");
    assert!(
        report.contains("t1"),
        "the unanswerable tool is named: {report}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn server_that_never_answers_is_not_reported_as_a_tool_verdict() {
    let dir = unique_dir("silent");
    let server = server_path(Answer::Silent);
    write_manifest(&dir, server.to_str().expect("utf8 path"), &["t1"]);

    let err = audit_in_process(&dir, "fixture").expect_err("a silent server yields no report");

    // Diagnosis must say "server did not respond" instead of hiding it in verdicts.
    assert!(
        matches!(err, CliAuditError::Audit(AuditError::NoAnswer(_))),
        "got {err:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn absent_command_exits_one_without_panicking() {
    let dir = unique_dir("absent");
    let absent = dir.join("absent-server.sh");
    write_manifest(&dir, absent.to_str().expect("utf8 path"), &["t1"]);

    let out = run_cli(&dir, "fixture");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert_eq!(out.status.code(), Some(1), "no server is exit 1: {out:?}");
    assert!(stderr.contains("spawn"), "the cause is named: {stderr}");
    assert!(!stderr.contains("panicked"), "no panic: {stderr}");
    assert!(!stdout.contains("OK"), "no empty OK on failure: {stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn skill_module_is_deferred_and_never_reads_as_a_pass() {
    let dir = unique_dir("skill");
    std::fs::write(dir.join("modules.toml"), SKILL_MODULES_TOML).expect("write modules.toml");

    let out = run_cli(&dir, "notes");
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert_eq!(
        out.status.code(),
        Some(0),
        "a deferral is not a failure: {out:?}"
    );
    assert!(
        stdout.contains("SKIPPED"),
        "deferral is its own line: {stdout}"
    );
    assert!(
        !stdout.contains("OK"),
        "a skipped audit must not read as a passed one: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// F-68: handshake rejection must reap the child process.
///
/// We check for "error occurred" — this already covers the silent failure — not the disappearance of PID.
/// `Child` In std, drop doesn't do kill or wait, so no process stays zombie. `impl Drop` Zombies remain until the end of the test.
/// 25 repetitions separate "always" from "almost always".
#[test]
fn handshake_failure_reaps_the_child_process() {
    const ROUNDS: usize = 25;
    let dir = unique_dir("reap");
    let pidfile = dir.join("child.pid");
    let script = dir.join("crash.sh");
    let body = SERVER_SH_CRASH.replace("__PIDFILE__", pidfile.to_str().expect("utf8 pidfile"));

    // Write to a separate thread: `execve` on the newly written script in tmpfs returns.
    // Approximately 3% of the time, if the writer and executer are the same thread (see `scripts_dir`).% Error is expected: the server should die, and the auditor should see it, not hang.
    let written = script.clone();
    let writer = std::thread::spawn(move || {
        std::fs::write(&written, body).expect("write the crashing server");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perm = std::fs::metadata(&written).expect("stat").permissions();
            perm.set_mode(0o755);
            std::fs::set_permissions(&written, perm).expect("chmod +x");
        }
    });
    writer.join().expect("fixture writer");

    write_manifest(&dir, script.to_str().expect("utf8 path"), &["t1"]);

    let mut pids = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        // The task is to ensure the server is restarted.
        let _ = audit_in_process(&dir, "fixture");
        let raw = std::fs::read_to_string(&pidfile).expect("the fixture records its pid");
        pids.push(raw.trim().parse::<u32>().expect("numeric pid"));
    }

    let leaked: Vec<String> = pids
        .iter()
        .map(|pid| format!("/proc/{pid}"))
        .filter(|entry| Path::new(entry).exists())
        .map(|entry| {
            let stat = std::fs::read_to_string(Path::new(&entry).join("stat")).unwrap_or_default();
            let state = stat
                .rsplit_once(')')
                .and_then(|(_, rest)| rest.split_whitespace().next())
                .unwrap_or("?");
            format!("{entry} state={state}")
        })
        .collect();
    assert!(
        leaked.is_empty(),
        "{} The children processes are not reapointed: {} The children processes are not reapointed. {leaked:?}",
        leaked.len(),
        ROUNDS
    );
    let _ = std::fs::remove_dir_all(&dir);
}
