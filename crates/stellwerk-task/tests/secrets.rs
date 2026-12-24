//! M5/packet-09 specification: the secret lives in the proxy, and there are no paths to it for the agent.
//!
//! It is checked that "we did not send anything", not a list: the environment is assembled from white.
//! List is not provided and does not contain a token name, arguments do not carry values, proxy configuration is outside.
//! Sandboxes (and this proves the kernel, without sandbox), proxy returns the body.
//! Without token value — it includes refusal.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use stellwerk_task::m5::sandbox_bwrap::Sandbox;
use stellwerk_task::m5::secrets::{
    agent_argv, read_token_outside, AgentEnv, ProxyError, ProxyRequest, SecretError, Token,
    TokenProxy,
};

const BUDGET: Duration = Duration::from_secs(30);
const TOUCH: [&str; 2] = ["/usr/bin/touch", "/bin/touch"];
/// Token name known by the system: it should not be in the agent's environment.
const NAME: &str = "GITHUB_TOKEN";
/// Token value is a constant, not a call: the test is looking for this exact string, and the string
/// gathered by the function would have found itself.
const VALUE: &str = "ghp-t0ken-never-in-the-agent-reach";
const HOST: &str = "api.github.com";
const PATH: &str = "/user";

fn token() -> Token {
    Token::new(NAME, VALUE).expect("name and values assigned")
}

/// Host environment is a list of pairs: exactly the form that the agent's environment is built from.
fn host(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|kv| (kv.0.to_owned(), kv.1.to_owned()))
        .collect()
}

/// System catalogs — only for reading. The list of DAN, not guessed: `--ro-bind` on
/// The absent source `bwrap` It is an error.
fn system_dirs() -> Vec<PathBuf> {
    ["/usr", "/bin", "/lib", "/lib64", "/etc"]
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect()
}

/// The program is taken from system directories: `/usr/bin/…` and `/bin/…` — the same.
/// A silent `None` would mean “to check without anything.”
fn in_system(names: &[&str]) -> PathBuf {
    let found = names.iter().map(PathBuf::from).find(|p| p.is_file());
    found.unwrap_or_else(|| panic!("There is no one of them. {names:?}"))
}

/// Fixture directory for the current process: name based on the tag to prevent splitting one copy.
fn fixture_root(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("sw-p09-{tag}-{}", std::process::id()))
}

/// 1 and 6: absent variable remains absent, not converted to.
/// `NAME=`Otherwise "not configured" and "configured in empty" would be one word.
#[test]
fn an_allowlisted_variable_the_host_lacks_stays_absent_and_never_becomes_a_blank_value() {
    let t = token();
    // Token lies under a different name on the host and does not enter the white list: white list.
    // List what is, not a filter, and "not listed" means "not included".
    let given = host(&[("PATH", "/usr/bin"), ("HOME", ""), ("CI_JOB_TOKEN", VALUE)]);
    let env = AgentEnv::assemble(&["PATH", "LANG", "HOME"], &given, &t).expect("builds");
    assert_eq!(env.absent, ["LANG".to_owned()]);
    assert_eq!(env.value("LANG"), None);
    // Empty value, HOST data, not a denial and not a refusal.
    // Substitution: remove the difference between it and absence means to invent data.
    assert_eq!(env.value("HOME"), Some(""));
    assert!(!env.reaches(&t));
}

/// Acceptance 2: attempt to pass the token through the agent's environment is rejected before the run, and the refusal calls the variable name, not the value.
/// The name of the variable, not the value.
#[test]
fn an_attempt_to_hand_the_token_through_the_agent_environment_is_refused() {
    let t = token();
    let refused = AgentEnv::assemble(&[NAME], &host(&[(NAME, VALUE)]), &t);
    let told = refused.expect_err("token in environment — refusal");
    match told {
        SecretError::TokenInEnvironment { name } => assert_eq!(name, NAME),
        other => panic!("token in environment — refusal, not {other:?}"),
    }
    // Refusal and by the value: the white list checks names, the secret is checked by its essence, and renaming it does not anonymize.
    // Two statements about the same name, "take the last one" would erase the difference between them.
    let alias = AgentEnv::assemble(&["PATH"], &host(&[("PATH", VALUE)]), &t);
    assert!(matches!(alias, Err(SecretError::TokenInEnvironment { .. })));
    // In the white list, two statements about the same name, "take the last one" would erase the difference between them.
    // In silence, the difference between them is erased.
    let twice = AgentEnv::assemble(&["PATH", "PATH"], &[], &t);
    let told = twice.expect_err("retry — refusal");
    assert!(matches!(told, SecretError::RepeatedName { .. }));
}

/// The command's arguments are visible in the process list, so a token there is
/// not anonymous: refusal happens before the vector is built.
#[test]
fn a_token_in_a_command_argument_is_refused_and_the_vector_is_never_built() {
    let t = token();
    // Number — position in vector, not at the end of arguments: it's visible in the list of processes.
    // Exactly `argv[2]`, and the refusal should indicate what's there.
    let asked = agent_argv(&t, "pi", &["--run", VALUE]).expect_err("token value — refusal");
    assert!(matches!(asked, SecretError::TokenInArguments { at: 2 }));
    // `argv[0]` — also an argument: the program is read in the list of processes the same way.
    let first = agent_argv(&t, VALUE, &[]).expect_err("The program is also an argument.");
    assert!(matches!(first, SecretError::TokenInArguments { at: 0 }));
    let clean = agent_argv(&t, "pi", &["--run", "task-1"]).expect("Pure arguments.");
    assert_eq!(clean, ["pi", "--run", "task-1"]);
}

/// The proxy inserts the token itself — this is visible on the wire — and returns the body without the token, even when the external service included the header in the response.
/// The proxy inserts the token itself — this is visible on the wire — and returns the body without the token, even when the external service included the header in the response.
#[test]
fn the_proxy_substitutes_the_token_and_returns_a_body_that_does_not_carry_it() {
    let proxy = TokenProxy::new(token());
    let request =
        ProxyRequest::new("GET", HOST, PATH, None, None).expect("Request without body is denied");
    let sent = proxy.send(request, |wire| {
        assert!(
            wire.contains(&format!("authorization: Bearer {VALUE}")),
            "{wire}"
        );
        Ok((200, format!("{{\"ok\":true,\"echo\":\"{wire}\"}}")))
    });
    let response = sent.expect("The proxy responds to the body.");
    assert_eq!(response.status, 200);
    assert!(response.body.contains("\"ok\":true"));
    // The outcome of a successful test is the same as a failed one: "likely the service won't capture the title" — not evidence, but "should not happen" in the journal.
    // The evidence of a failed test is the same as a successful one: "should not happen" in the journal is "it happened".
    assert!(
        !response.body.contains(VALUE),
        "The body of the response: {}",
        response.body
    );
    assert!(!response.body.to_lowercase().contains("authorization"));
}

/// The refusal reason may echo the authorization header; it is scrubbed because
/// otherwise the refusal itself would become a leak channel.
#[test]
fn a_proxy_failure_whose_cause_echoes_the_authorization_header_carries_no_token() {
    let proxy = TokenProxy::new(token());
    let request =
        ProxyRequest::new("GET", HOST, PATH, None, None).expect("Request without body is denied");
    let failed = proxy.send(request, |wire| Err(format!("reset while sending {wire}")));
    let refused = match failed {
        Err(ProxyError::Upstream { reason }) => reason,
        Ok(other) => panic!("A transport error is a refusal, not a denial. {other:?}"),
    };
    // Checks and text for a human, and `Debug`The refusal appears and is raised in the error message.
    let shown = format!("{refused}{refused:?}");
    assert!(!shown.contains(VALUE), "A refusal without a token: {shown}");
    assert!(
        !shown.to_lowercase().contains("authorization"),
        "A refusal without echo: {shown}"
    );
}

/// A token value of zero — absence of data, not "token equal to zero": such a leak would have been removed from the diagnosis entirely and would have returned from there with a reversed word.
/// It would print the value in any refusal message — hence by hand.
#[test]
fn a_blank_token_is_refused_and_its_debug_output_carries_no_value() {
    let blank = Token::new(NAME, "  ").expect_err("A null value is a refusal.");
    assert!(matches!(blank, SecretError::BlankToken { field: "value" }));
    let unnamed = Token::new(" ", VALUE).expect_err("A null name is a refusal.");
    assert!(matches!(unnamed, SecretError::BlankToken { field: "name" }));
    // `derive(Debug)` In paragraph 5: The proxy configuration is outside the sandbox agent. The fixture is located in a directory that is not the root of any bind assignment: such a fixture would be created anew in the sandbox layer, and unreachability would be proven exactly nothing.
    let shown = format!("{:?}", token());
    assert!(!shown.contains(VALUE), "{shown}");
}

/// It would print the value in any refusal message — hence by hand.
/// In paragraph 8: The fixture would be created anew in the sandbox layer, and unreachability would be proven exactly nothing. `bwrap` It would print the value in any refusal message — hence by hand.
/// It would print the value in any refusal message — hence by hand.
#[test]
fn the_proxy_configuration_is_unreachable_from_the_sandbox_and_the_kernel_denies_it() {
    let root = fixture_root("cfg");
    let (work, tmp) = (root.join("work"), root.join("tmp"));
    let config = fixture_root("cfg-outside").join("proxy.conf");
    for dir in [
        &work,
        &tmp,
        config.parent().expect("Configuration directory"),
    ] {
        fs::create_dir_all(dir).expect("The fixture directory has been created.");
    }
    fs::write(&config, VALUE).expect("The configuration is recorded.");
    let sandbox = Sandbox {
        work: work.clone(),
        tmp: tmp.clone(),
        read_only: system_dirs(),
        window: Duration::from_secs(60),
    };
    // Everything an agent sees: a working copy, a directory of temporary files, and system directories.
    let mut visible = vec![work.clone(), tmp];
    visible.extend(sandbox.read_only.iter().cloned());
    let touch = in_system(&TOUCH);
    // The real run: `bwrap` It must be in the system, and its absence — a test failure, not a reason to declare a boundary.
    // A boundary cannot be declared without it.
    let run = |target: &Path| -> Output {
        let args = [target.to_str().expect("The path from temp_dir is valid")];
        let mut cmd = sandbox
            .command(&work, &touch, &args, BUDGET)
            .expect("Permission granted.");
        cmd.output()
            .expect("No `bwrap` There is no end-to-end acceptance.")
    };

    // Without a sandbox: the configuration is available on the host, otherwise it would have been a fixture.
    let plain = Command::new(&touch)
        .arg(&config)
        .output()
        .expect("start control starts");
    assert!(plain.status.success(), "{plain:?}");
    fs::remove_file(&config).expect(
        "The fixture is removed, otherwise the refusal cannot be distinguished from \"there is\".",
    );

    // A copy of the configuration under the working directory is visible to the agent: this is a bind. `--bind`. This means
    // The boundary check is not a superstition, and the configuration under the bind directory cannot be.
    let inner = work.join("proxy.conf");
    fs::write(&inner, VALUE).expect("An internal copy is recorded.");
    assert!(
        run(&inner).status.success(),
        "The file under the bind is visible to the agent."
    );
    let inside = read_token_outside(&inner, &visible, NAME).expect_err("Under bind — refusal.");
    assert_eq!(
        inside,
        SecretError::ConfigInsideSandbox {
            root: work.clone(),
            path: inner
        }
    );

    // The real kernel refusal: there is no path or directory in the process namespace.
    let denied = run(&config);
    assert!(!denied.status.success(), "{denied:?}");
    assert!(!config.exists());
    // Outside the sandbox, the configuration is read — otherwise, it would not have been a refusal.
    // The file is returned to the disk after the kernel refusal: until it is gone, the refusal would be "not readable".
    // not "no path", and this is another incident.
    fs::write(&config, VALUE).expect("The configuration is returned.");
    let read = read_token_outside(&config, &visible, NAME).expect("The external is readable.");
    assert!(
        !format!("{read:?}").contains(VALUE),
        "Reading does not print the token."
    );
}
