use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static SEQ: AtomicUsize = AtomicUsize::new(0);

const FILE_POLICY: &str = r#"
[policy]
id = "file-policy"
version = 7

[[rule]]
rule_id = "r2-allow"
reason_code = "file_rule"
priority = 3
risk = "R2"
min_caller = "L2Contributor"
verdict = "allow"
"#;

fn scratch(label: &str) -> PathBuf {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let path = std::env::temp_dir().join(format!(
        "stellwerk-policy-{label}-{}-{seq}.toml",
        std::process::id()
    ));
    let _ = fs::remove_file(&path);
    path
}

fn run(args: &[&str], policy_env: Option<&PathBuf>) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stellwerk"));
    command.args(args).env_remove("STELLWERK_POLICY");
    if let Some(path) = policy_env {
        command.env("STELLWERK_POLICY", path);
    }
    command.output().expect("stellwerk must start")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn policy_check_validates_embedded_and_explicit_file() {
    let embedded = run(&["policy", "check"], None);
    assert!(
        embedded.status.success(),
        "embedded policy check failed: {}",
        stderr(&embedded)
    );
    let text = stdout(&embedded);
    assert!(
        text.starts_with("ok policy_id=stellwerk-default version=1 digest="),
        "unexpected check output: {text}"
    );
    assert!(text.trim_end().ends_with(" rules=8"), "output: {text}");

    let valid = scratch("valid");
    fs::write(&valid, FILE_POLICY).expect("valid policy written");
    let checked = run(
        &["policy", "check", "--file", &valid.to_string_lossy()],
        None,
    );
    assert!(
        checked.status.success(),
        "file policy check failed: {}",
        stderr(&checked)
    );
    assert!(
        stdout(&checked).starts_with("ok policy_id=file-policy version=7 digest="),
        "unexpected file policy output: {}",
        stdout(&checked)
    );
    let _ = fs::remove_file(&valid);

    let invalid = scratch("invalid");
    fs::write(&invalid, "not a policy").expect("invalid policy written");
    let rejected = run(
        &["policy", "check", "--file", &invalid.to_string_lossy()],
        None,
    );
    assert!(!rejected.status.success(), "invalid policy must fail");
    assert!(
        stderr(&rejected).contains("policy parse"),
        "{}",
        stderr(&rejected)
    );
    let _ = fs::remove_file(&invalid);

    let missing = scratch("missing");
    let absent = run(
        &["policy", "check", "--file", &missing.to_string_lossy()],
        None,
    );
    assert!(!absent.status.success(), "missing policy must fail");
    assert!(stderr(&absent).contains("missing"), "{}", stderr(&absent));
}

#[test]
fn policy_uses_stellwerk_policy_env_and_file_overrides_it() {
    let env_path = scratch("env");
    fs::write(&env_path, FILE_POLICY).expect("env policy written");

    let from_env = run(&["policy", "check"], Some(&env_path));
    assert!(
        from_env.status.success(),
        "env policy check failed: {}",
        stderr(&from_env)
    );
    assert!(
        stdout(&from_env).contains("policy_id=file-policy"),
        "env policy not selected: {}",
        stdout(&from_env)
    );

    let explicit_path = scratch("explicit");
    fs::write(
        &explicit_path,
        FILE_POLICY.replace("file-policy", "explicit-policy"),
    )
    .expect("explicit policy written");
    let from_file = run(
        &[
            "policy",
            "check",
            "--file",
            &explicit_path.to_string_lossy(),
        ],
        Some(&env_path),
    );
    assert!(
        from_file.status.success(),
        "explicit policy check failed: {}",
        stderr(&from_file)
    );
    assert!(
        stdout(&from_file).contains("policy_id=explicit-policy"),
        "--file must override STELLWERK_POLICY: {}",
        stdout(&from_file)
    );

    let _ = fs::remove_file(&env_path);
    let _ = fs::remove_file(&explicit_path);
}

#[test]
fn policy_explain_names_one_rule_and_rejects_unknown_ids() {
    let explained = run(&["policy", "explain", "r2-ask"], None);
    assert!(
        explained.status.success(),
        "explain failed: {}",
        stderr(&explained)
    );
    let text = stdout(&explained);
    assert!(
        text.contains("policy_id=stellwerk-default version=1 digest="),
        "missing policy identity: {text}"
    );
    assert!(
        text.contains(
            "rule_id=r2-ask reason_code=network_egress risk=R2 priority=20 min_caller=L3Maintainer verdict=ask"
        ),
        "unexpected explanation: {text}"
    );

    let unknown = run(&["policy", "explain", "no-such-rule"], None);
    assert!(!unknown.status.success(), "unknown rule must fail");
    assert!(
        stderr(&unknown).contains("no policy rule `no-such-rule`"),
        "{}",
        stderr(&unknown)
    );
}

#[test]
fn policy_simulate_selects_by_priority_and_enforces_caller_level() {
    let owner = run(
        &[
            "policy",
            "simulate",
            "--risk",
            "R2",
            "--caller",
            "L3Maintainer",
        ],
        None,
    );
    assert!(
        owner.status.success(),
        "simulate failed: {}",
        stderr(&owner)
    );
    let text = stdout(&owner);
    assert!(
        text.contains("risk=R2 caller=L3Maintainer"),
        "missing simulated inputs: {text}"
    );
    assert!(
        text.contains(
            "rule_id=r2-ask reason_code=network_egress rule_risk=R2 priority=20 min_caller=L3Maintainer verdict=ask"
        ),
        "unexpected simulation: {text}"
    );

    let below = run(
        &[
            "policy",
            "simulate",
            "--risk",
            "R2",
            "--caller",
            "L2Contributor",
        ],
        None,
    );
    assert!(!below.status.success(), "insufficient caller must fail");
    assert!(
        stderr(&below).contains("requires caller L3Maintainer"),
        "{}",
        stderr(&below)
    );

    let unclassified = run(
        &[
            "policy",
            "simulate",
            "--risk",
            "unclassified",
            "--caller",
            "L5Owner",
        ],
        None,
    );
    assert!(
        unclassified.status.success(),
        "unclassified simulate failed: {}",
        stderr(&unclassified)
    );
    assert!(
        stdout(&unclassified).contains("rule_id=unclassified-ask"),
        "highest-priority unclassified rule must win: {}",
        stdout(&unclassified)
    );
}

#[test]
fn policy_simulate_rejects_invalid_inputs() {
    let risk = run(
        &[
            "policy",
            "simulate",
            "--risk",
            "R9",
            "--caller",
            "L2Contributor",
        ],
        None,
    );
    assert!(!risk.status.success(), "invalid risk must fail");
    assert!(
        stderr(&risk).contains("invalid risk class `R9`"),
        "{}",
        stderr(&risk)
    );

    let caller = run(
        &["policy", "simulate", "--risk", "R0", "--caller", "L9God"],
        None,
    );
    assert!(!caller.status.success(), "invalid caller must fail");
    assert!(
        stderr(&caller).contains("invalid caller level `L9God`"),
        "{}",
        stderr(&caller)
    );
}
