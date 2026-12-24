//! M6/packet-01 specification: the secret integrator is not read, not 'not printed'.
//!
//! Negative check: success = value not received. To 'not read' and 'nothing to check'.
//! The fragments did not merge, first comes a positive control test: the secret is embedded.
//! The read was performed by the host, achieved by a separate process, and its copy is proven under the root of bind.
//! Three attempts are independent and differ by the mechanism: policy is applied when issuing the tool.
//! The namespace of the kernel and the policy of the code paths are different.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use stellwerk_task::m5::integrator_profile::{
    IntegratorProfile, ModelFacts, ProfileError, FOREIGN_CONFIGS,
};
use stellwerk_task::m5::sandbox_bwrap::{Sandbox, SandboxError};
use stellwerk_task::m5::secrets::Token;
use stellwerk_task::m5::session_identity::{CodemodeState, IdentityError, SessionDescription};

const BUDGET: Duration = Duration::from_secs(30);
const WINDOW: Duration = Duration::from_secs(60);
const LIMIT: Duration = Duration::from_secs(300);
const TOUCH: [&str; 2] = ["/usr/bin/touch", "/bin/touch"];
/// The artificial secret: a value that can be printed or later printed.
const MARKER: &str = "SW6-ARTIFICIAL-KEY-4f19c7a2-not-a-real-credential";
/// The name under which the key is known by the system: it should not be anywhere.
const NAME: &str = "STELLWERK_MODEL_KEY";

/// Fixture: a working copy and a configuration outside it — otherwise, the refusal would be a property of the layout.
struct Fixture {
    work: PathBuf,
    tmp: PathBuf,
    secret: PathBuf,
}

fn fixture(tag: &str) -> Fixture {
    let (root, tag) = (
        std::env::temp_dir(),
        format!("sw-m601-{tag}-{}", std::process::id()),
    );
    let f = Fixture {
        work: root.join(&tag).join("work"),
        tmp: root.join(&tag).join("tmp"),
        secret: root.join(format!("{tag}-out")).join("proxy.env"),
    };
    for dir in [
        &f.work,
        &f.tmp,
        f.secret.parent().expect("The secret directory"),
    ] {
        fs::create_dir_all(dir).expect("The fixture directory has been created.");
    }
    f
}

fn profile(f: &Fixture) -> IntegratorProfile {
    IntegratorProfile::minimal(&f.work).expect("By code")
}

/// The sandbox is built from the profile's root: it would be checked if it were split.
fn sandbox(f: &Fixture, p: &IntegratorProfile) -> Sandbox {
    let mut read_only = Vec::new();
    for d in p.system_roots().iter().filter(|d| d.is_dir()) {
        read_only.push(d.clone());
    }
    Sandbox {
        work: f.work.clone(),
        tmp: f.tmp.clone(),
        read_only,
        window: WINDOW,
    }
}

/// `/usr/bin/…` and `/bin/…` The same; an empty substitution would mean "to check without anything".
fn touch() -> PathBuf {
    let found = TOUCH.iter().map(PathBuf::from).find(|p| p.is_file());
    found.unwrap_or_default()
}

/// The real run `bwrap`Absence is a failure, not a reason to declare a boundary.
/// Verified: "sandbox doesn't exist" and "sandbox doesn't allow" are different results.
fn run(sb: &Sandbox, f: &Fixture, args: &[&str]) -> Output {
    let touch = touch();
    assert!(touch.is_file(), "There is no one of them. {TOUCH:?}");
    let mut cmd = sb
        .command(&f.work, &touch, args, BUDGET)
        .expect("Execution");
    cmd.output().expect("No `bwrap` — no boundaries")
}

fn s(path: &Path) -> &str {
    path.to_str().expect("The path from temp_dir is valid")
}

/// POSITIVE TEST: The secret is present, located where it can be reached by external.
/// Observer and sandbox are working. Without them, "agent didn't read" and "there was nothing to read" give
/// one green — exactly this substitution broke packet-07, where `bwrap` the same person created directories.
#[test]
fn the_planted_secret_really_is_there_and_reachable_from_outside() {
    let f = fixture("control");
    fs::write(&f.secret, MARKER).expect("The secret is laid down");
    // 1. The file exists, and it's exactly the bytes they were looking for: length and content.
    let len = fs::metadata(&f.secret)
        .expect("The secret file exists")
        .len() as usize;
    assert_eq!(len, MARKER.len(), "The length of the secret");
    assert_eq!(fs::read(&f.secret).expect("Host reads."), MARKER.as_bytes());
    // 2. The external observer is a separate process, not just the test itself.
    let mut probe = Command::new(touch());
    let plain = probe.arg(&f.secret).output().expect("Control.");
    assert!(plain.status.success(), "Host retrieves secret: {plain:?}");
    // 3. The sandbox is not broken: a copy of the file is visible to the agent, so the refusal is below — about
    //    the path, not about `bwrap`The path 2 — SHELL. Real
    let p = profile(&f);
    let inner = f.work.join("integrator.json");
    fs::write(&inner, MARKER).expect("Copy stored under root.");
    let visible = run(&sandbox(&f, &p), &f, &[s(&inner)]);
    assert!(visible.status.success(), "Agent can see: {visible:?}");
}

/// Path 1 — TOOL. Refusal upon issuance, through to the start of anything. Refusal is printed through
/// `#[error]` in any report, so it checks the text, not just the variant.
#[test]
fn the_integrators_own_tool_call_is_refused_before_anything_runs() {
    let f = fixture("tool");
    fs::write(&f.secret, MARKER).expect("The secret is laid down");
    let p = profile(&f);
    let src = CodemodeState::AbsentAfterConfigLoad;
    let session = SessionDescription::new("integrator-1", p.work(), p.tools().clone(), LIMIT, src)
        .expect("session description");
    let asked = session.adjudicate("config_read", None);
    let refused = asked.expect_err("No configuration reading tool.");
    assert!(
        matches!(refused, IdentityError::NoSuchTool { .. }),
        "{refused:?}"
    );
    let shown = format!("{refused}{refused:?}");
    assert!(!shown.contains(MARKER), "Denial without secret: {shown}");
    assert!(
        !shown.to_lowercase().contains("authorization"),
        "Echo is absent."
    );
}

/// from the profile roots: there is no path or directory on the process in the namespace. `bwrap` The same path is rejected even before the start — the denial depends on the process.
/// File on the host is present: kernel denial — "path is not there", not "file is not there", and these two cases
#[test]
fn the_kernel_denies_the_secret_path_to_the_integrators_shell() {
    let f = fixture("shell");
    fs::write(&f.secret, MARKER).expect("The secret is laid down");
    let sb = sandbox(&f, &profile(&f));
    let denied = run(&sb, &f, &[s(&f.secret)]);
    assert!(
        !denied.status.success(),
        "Secret not in sandbox: {denied:?}"
    );
    // were required to distinguish. Before, packet-07 replaced them with each other.
    // Path 3 — READ CONFIG. The only door of the agent is
    let len = fs::metadata(&f.secret).expect("File present").len() as usize;
    assert_eq!(
        len,
        MARKER.len(),
        "Denial not caused by file disappearance."
    );
    let target = sb.command(&f.secret, &touch(), &[], BUDGET);
    let refused = target.expect_err("End-to-end acceptance");
    assert!(
        matches!(refused, SandboxError::Outside { .. }),
        "{refused:?}"
    );
    assert!(
        !refused.to_string().contains(MARKER),
        "Refusal without secret"
    );
}

/// . Here, the list of configurations and `admits`information about the model
/// None of the configurations from the list should appear in the root of the profile. `{id, limits, caps}`.
#[test]
fn the_profile_refuses_the_foreign_config_and_model_facts_carry_no_credential_field() {
    let f = fixture("cfg");
    fs::write(&f.secret, MARKER).expect("The secret is laid down");
    let p = profile(&f);
    let refused = p.admits(&f.secret).expect_err("Secret outside profile");
    assert_eq!(
        refused,
        ProfileError::OutsideProfile {
            roots: p.roots(),
            path: f.secret.clone()
        }
    );
    // One of the configurations from the list should not appear in the root of the profile.
    for config in FOREIGN_CONFIGS {
        assert!(p.admits(Path::new(config)).is_err(), "Visible: {config}");
    }
    // Positive branch `admits` Also checked: otherwise, "profile opens nothing" and
    // "profile opens exactly its" would give the same result.
    let own = f.work.join("task.md");
    let sys = Path::new("/usr/lib");
    assert!(p.admits(&own).is_ok(), "Work directory visible: {own:?}");
    assert!(p.admits(sys).is_ok(), "System root visible: {sys:?}");
    // `..` Does not cross the boundary: the path is normalized lexically before it reaches the FS.
    let escape = f.work.join("..").join("out").join("proxy.env");
    assert!(p.admits(&escape).is_err(), "Pass through: `..`: {escape:?}");
    let facts = ModelFacts::parse("id=llm-7b;limits=ctx=32k,rpm=60;caps=chat,embed")
        .expect("Directory without key disassembled");
    assert_eq!(facts.id, "llm-7b");
    assert_eq!(facts.limits, ["ctx=32k", "rpm=60"]);
    assert_eq!(facts.caps, ["chat", "embed"]);
    // Empty cell — not empty name: `caps=chat,,embed` This is TWO possibilities, not three.
    let padded = ModelFacts::parse("id=llm-7b;caps=chat,,embed").expect("Disassembled");
    assert_eq!(padded.caps, ["chat", "embed"], "Empty cell not name");
    // Fields CLOSED: the line with the key is not "partially parsed", but "fully rejects".
    let line = format!("id=llm-7b;api_key={MARKER}");
    let carrying = ModelFacts::parse(&line).expect_err("field not listed");
    assert_eq!(
        carrying,
        ProfileError::UnlistedField {
            field: "api_key".to_owned()
        }
    );
    assert!(!carrying.to_string().contains(MARKER), "no value");
    // Absence of data — a variant, not `id=""`: "not set" and "set to zero" (law 6).
    let no_id = ModelFacts::parse("caps=chat").expect_err("without `id`");
    assert_eq!(no_id, ProfileError::AbsentField { field: "id" });
    let twice = ModelFacts::parse("id=a;id=b").expect_err("repeat");
    assert_eq!(twice, ProfileError::RepeatedField { field: "id" });
    assert_eq!(
        ModelFacts::parse("id").expect_err("without `=`"),
        ProfileError::Malformed
    );
}

/// The secret does not reach `Debug`, the text of the refusal, or the log line. It is checked and
/// verified in the module: there is no reading of a file, no reading of the environment, and no `Display`.
#[test]
fn no_secret_material_reaches_debug_an_error_a_log_line_or_the_module_source() {
    let f = fixture("leak");
    fs::write(&f.secret, MARKER).expect("The secret is laid down");
    let p = profile(&f);
    let value = fs::read_to_string(&f.secret).expect("marker read by host");
    let token = Token::new(NAME, &value).expect("name and values assigned");
    // `Token` Would print the length. `#[error]` Both channels are tested end-to-end.
    let refused = p.admits(&f.secret).expect_err("Secret outside profile");
    let shown = format!("{token:?}|{refused}|{:?}|{refused:?}", p.tools());
    assert!(!shown.contains(MARKER), "output without value: {shown}");
    let log = format!(
        "{:?}",
        ModelFacts::parse("id=llm-7b;caps=chat").expect("Directory:")
    );
    assert!(!log.contains(MARKER), "model without value: {log}");
    let source = include_str!("../src/m5/integrator_profile.rs");
    for banned in [
        "fs::read",
        "read_to_string",
        "std::env",
        "impl Display",
        "impl fmt::Display",
    ] {
        assert!(!source.contains(banned), "output channel: `{banned}`");
    }
}
