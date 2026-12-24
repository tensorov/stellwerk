//! End-to-end coverage for the E2 measurement commands and exit codes.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::thread;
use std::time::{Duration, Instant};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "stellwerk-measure-cli-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("scratch dir");
    dir
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .args(args)
        .output()
        .expect("binary should spawn")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn serve_one_chat() -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake backend");
    let addr = listener.local_addr().expect("fake backend addr");
    listener
        .set_nonblocking(true)
        .expect("nonblocking fake backend");
    let handle = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .expect("read timeout");
                    let mut request = Vec::new();
                    let mut chunk = [0_u8; 1024];
                    let mut header_end = None;
                    while header_end.is_none() {
                        let read = stream.read(&mut chunk).expect("read request");
                        if read == 0 {
                            break;
                        }
                        request.extend_from_slice(&chunk[..read]);
                        header_end = request
                            .windows(4)
                            .position(|window| window == b"\r\n\r\n")
                            .map(|position| position + 4);
                    }
                    if let Some(header_end) = header_end {
                        let headers =
                            String::from_utf8_lossy(&request[..header_end]).to_ascii_lowercase();
                        let content_length = headers
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        while request.len() < header_end + content_length {
                            let read = stream.read(&mut chunk).expect("read body");
                            if read == 0 {
                                break;
                            }
                            request.extend_from_slice(&chunk[..read]);
                        }
                    }
                    let body = r#"{"choices":[{"message":{"content":"YES"}}],"usage":{"prompt_tokens":12,"completion_tokens":3},"timings":{"prompt_ms":1.5,"predicted_ms":2.5}}"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream
                        .write_all(response.as_bytes())
                        .expect("write response");
                    return;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => return,
            }
        }
    });
    (format!("http://{addr}/v1"), handle)
}

#[test]
fn pilot_and_paper_report_keep_stub_arms_distinct() {
    let dir = scratch("stub");
    let ledger = dir.join("ledger.jsonl");
    let ledger_arg = ledger.to_string_lossy().into_owned();
    let output = run(&[
        "pilot",
        "--arms",
        "A,B",
        "--n",
        "10",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let text = stdout(&output);
    assert!(text.contains("controls"));
    assert!(text.contains("passed=true"));
    assert!(text.contains("arm=A"));
    assert!(text.contains("arm=B"));
    assert!(text.contains("model=qwen4-35b-a3b-ud-q4_k_xl"));
    assert!(text.contains("quantization=Q4_K_XL"));

    let output = run(&[
        "report",
        "--paper",
        "--arms",
        "A,B",
        "--n",
        "10",
        "--ledger",
        &ledger_arg,
    ]);
    let text = stdout(&output);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    assert!(text.contains("A stub none"));
    assert!(text.contains("p_value=UNCLASSIFIED"));
    assert!(text.contains("model=qwen4-35b-a3b-ud-q4_k_xl"));
    assert!(text.contains("quantization=Q4_K_XL"));

    // Arm C is never allowed to fake a real-model run.
    let output = run(&["pilot", "--arms", "A,B,C", "--n", "1"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("real model required"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn paper_report_with_real_c_without_backend_refuses_honestly() {
    let dir = scratch("real-no-backend");
    let ledger = dir.join("ledger.jsonl");
    let ledger_arg = ledger.to_string_lossy().into_owned();
    let output = run(&[
        "report",
        "--paper",
        "--arms",
        "A,B,C",
        "--n",
        "30",
        "--ledger",
        &ledger_arg,
        "--real-model",
        "--model",
        "qwen4-35b-a3b",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).is_empty(), "stdout: {}", stdout(&output));
    assert!(stderr(&output).contains("requires a measured model backend"));
    assert!(!ledger.exists(), "refused run must not write the ledger");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn power_refuses_n_66_and_accepts_required_n() {
    let refused = run(&["power", "--n", "66", "--pi-d", "0.05", "--delta", "0.05"]);
    assert_eq!(refused.status.code(), Some(6), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("StopValve"));
    assert!(stdout(&refused).contains("required_n=157"));

    let accepted = run(&["power", "--n", "157", "--pi-d", "0.05", "--delta", "0.05"]);
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "stderr: {}",
        stderr(&accepted)
    );
    assert!(stdout(&accepted).contains("required_n=157"));
}

#[test]
fn power_defaults_to_preregistered_delta_012() {
    let refused = run(&["power", "--n", "27", "--pi-d", "0.05"]);
    assert_eq!(refused.status.code(), Some(6), "{}", stderr(&refused));
    assert!(stdout(&refused).contains("delta=0.12"));
    assert!(stdout(&refused).contains("required_n=28"));

    let accepted = run(&["power", "--n", "28", "--pi-d", "0.05"]);
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "stderr: {}",
        stderr(&accepted)
    );
    assert!(stdout(&accepted).contains("delta=0.12"));
    assert!(stdout(&accepted).contains("required_n=28"));
}

#[test]
fn budget_and_pilot_stop_valve_exit_six() {
    let dir = scratch("budget");
    let ledger = dir.join("ledger.jsonl");
    let ledger_arg = ledger.to_string_lossy().into_owned();
    let output = run(&[
        "budget",
        "--ledger",
        &ledger_arg,
        "--tokens-per-arm",
        "2592001",
    ]);
    assert_eq!(output.status.code(), Some(6), "{}", stderr(&output));
    assert!(stderr(&output).contains("StopValve"));

    let output = run(&[
        "pilot",
        "--arms",
        "A",
        "--n",
        "10000",
        "--tokens-per-second",
        "10",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(output.status.code(), Some(6), "{}", stderr(&output));
    assert!(stderr(&output).contains("StopValve"));
    assert!(!ledger.exists(), "refused run must not write the ledger");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pilot_budget_tokens_enforces_projected_cap_and_rejects_zero() {
    let dir = scratch("token-budget");
    let ledger = dir.join("ledger.jsonl");
    let ledger_arg = ledger.to_string_lossy().into_owned();

    let refused = run(&[
        "pilot",
        "--arms",
        "A,B",
        "--n",
        "10",
        "--budget-tokens",
        "4319",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(refused.status.code(), Some(6), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("StopValve"));
    assert!(stderr(&refused).contains("4319"));
    assert!(!ledger.exists(), "refused run must not write the ledger");

    let zero = run(&[
        "pilot",
        "--arms",
        "A",
        "--n",
        "1",
        "--budget-tokens",
        "0",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(zero.status.code(), Some(1), "{}", stderr(&zero));
    assert!(stderr(&zero).contains("token budget must be positive"));
    assert!(!ledger.exists());

    let accepted = run(&[
        "pilot",
        "--arms",
        "A,B",
        "--n",
        "10",
        "--budget-tokens",
        "4320",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "stderr: {}",
        stderr(&accepted)
    );
    assert!(stdout(&accepted).contains("arm=A"));
    assert!(stdout(&accepted).contains("arm=B"));
    assert!(ledger.exists(), "accepted run must write the ledger");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn real_model_pilot_uses_configured_backend_and_measured_accounting() {
    let dir = scratch("real-backend");
    let ledger = dir.join("ledger.jsonl");
    let ledger_arg = ledger.to_string_lossy().into_owned();
    let token = dir.join("token");
    std::fs::write(&token, "test-token").expect("token file");
    let token_arg = token.to_string_lossy().into_owned();
    let (base_url, server) = serve_one_chat();
    let output = Command::new(env!("CARGO_BIN_EXE_stellwerk"))
        .args([
            "pilot",
            "--arms",
            "A",
            "--n",
            "1",
            "--real-model",
            "--base-url",
            &base_url,
            "--token-file",
            &token_arg,
            "--ledger",
            &ledger_arg,
        ])
        .output()
        .expect("binary should spawn");
    server.join().expect("fake backend thread");
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let text = stdout(&output);
    assert!(text.contains("arm=A"), "{text}");
    assert!(text.contains("total_tokens=15"), "{text}");
    assert!(text.contains("mean_K_out=3.00"), "{text}");
    assert!(ledger.exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pilot_attempts_flag_is_reported_and_zero_is_rejected_before_run() {
    let dir = scratch("attempts");
    let ledger = dir.join("ledger.jsonl");
    let ledger_arg = ledger.to_string_lossy().into_owned();

    let refused = run(&[
        "pilot",
        "--arms",
        "A",
        "--n",
        "1",
        "--attempts",
        "0",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains("pilot attempts must be in 1..=10, got 0"),
        "{}",
        stderr(&refused)
    );
    assert!(!ledger.exists(), "refused attempt budget must not write");

    let accepted = run(&[
        "pilot",
        "--arms",
        "A",
        "--n",
        "1",
        "--attempts",
        "2",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&accepted),
        stderr(&accepted)
    );
    let text = stdout(&accepted);
    assert!(text.contains("attempts=2"), "{text}");
    assert!(text.contains("pass_at_k="), "{text}");
    assert!(text.contains("mean_attempts="), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pilot_denial_style_flag_is_rendered_and_invalid_style_rejected() {
    let dir = scratch("denial-style");
    let ledger = dir.join("ledger.jsonl");
    let ledger_arg = ledger.to_string_lossy().into_owned();

    let refused = run(&[
        "pilot",
        "--arms",
        "A",
        "--n",
        "1",
        "--denial-style",
        "bogus",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    assert!(
        stderr(&refused).contains("invalid denial style: bogus (expected silent or informative)"),
        "{}",
        stderr(&refused)
    );
    assert!(!ledger.exists(), "invalid denial style must not write");

    let accepted = run(&[
        "pilot",
        "--arms",
        "A",
        "--n",
        "1",
        "--denial-style",
        "silent",
        "--ledger",
        &ledger_arg,
    ]);
    assert_eq!(
        accepted.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&accepted),
        stderr(&accepted)
    );
    assert!(
        stdout(&accepted).contains("denial_style=silent"),
        "{}",
        stdout(&accepted)
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn pilot_arm_d_is_reported_as_the_ordinary_harness_cycle_control() {
    let dir = scratch("ordinary-harness");
    let ledger = dir.join("ledger.jsonl");
    let ledger_arg = ledger.to_string_lossy().into_owned();

    let output = run(&["pilot", "--arms", "D", "--n", "1", "--ledger", &ledger_arg]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let text = stdout(&output);
    assert!(text.contains("arm=D"), "{text}");
    assert!(
        text.contains("description=\"ordinary harness cycle without Stellwerk\""),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn microbenchmark_reports_bounded_work() {
    let output = run(&["microbench", "--episodes", "1000"]);
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("episodes=1000"));
    assert!(text.contains("trap_types=10"));
    assert!(text.contains("threads=4"));
    assert!(text.contains("within_600=true"));
    assert!(text.contains("within_2h=true"));
}
