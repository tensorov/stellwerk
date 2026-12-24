use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::m5::sandbox_bwrap::Sandbox;
use stellwerk_task::m5::secrets::{agent_argv, AgentEnv, SecretError, Token};
use stellwerk_task::m5::FixtureEngine;
use stellwerk_task::orchestrator::{SandboxWorker, StaticRegistry, ToolEntry};
use stellwerk_task::runner::{
    authorize, run_once, Call, CallAttempt, CallVerdict, RiskRegistry, Worker,
};

const WINDOW: Duration = Duration::from_secs(60);
const BUDGET: Duration = Duration::from_secs(30);
const TOKEN_NAME: &str = "GITHUB_TOKEN";
const TOKEN_VALUE: &str = "ghp-n1-09-never-in-the-agent-reach";
const R0: ToolRisk = ToolRisk::Classified(RiskClass::R0);
const R5: ToolRisk = ToolRisk::Classified(RiskClass::R5);

/// Host registry for verifying classification authority: `bash` It contains: `R5`.
/// This, that is, the same door as the production registry; `StaticRegistry`, so it is; `bash` , therefore it is.
/// It is added to `TOOL_REGISTRY` (only production tools), and the test
/// provides the registry explicitly — just as it does `with_registry`.
static HOST_RISK: &[ToolEntry] = &[ToolEntry {
    module: "fs",
    tool: "bash",
    class: RiskClass::R5,
}];

/// The trusted registry: the tool class comes here, not from `call.risk`.
/// `bash`/`fs` — reading R0, `r5`/`fs` — irreversible destruction. Without it,
/// `SandboxWorker` would have used the production registry, unaware of test names,
/// and the refusal would have come from unknown, not from the tested class.
struct TestRegistry {
    entries: Vec<(String, String, ToolRisk)>,
}

impl TestRegistry {
    fn new() -> Self {
        Self {
            entries: vec![
                ("bash".into(), "fs".into(), R0),
                ("r5".into(), "fs".into(), R5),
            ],
        }
    }
}

impl RiskRegistry for TestRegistry {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
        self.entries
            .iter()
            .find(|(t, m, _)| t == tool && m == module)
            .map(|(_, _, risk)| *risk)
            .ok_or(PermissionError::TableIncomplete {
                risk: RiskClass::R0,
            })
    }
}

fn system_dirs() -> Vec<PathBuf> {
    ["/usr", "/bin", "/lib", "/lib64", "/etc"]
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect()
}
fn in_system(names: &[&str]) -> PathBuf {
    names
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .unwrap()
}
fn fixture_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sw-n1-09-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}
fn sandbox(root: &Path) -> Sandbox {
    let work = root.join("work");
    let tmp = root.join("tmp");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    Sandbox {
        work,
        tmp,
        read_only: system_dirs(),
        window: WINDOW,
    }
}
fn marker(root: &Path) -> PathBuf {
    root.join("work").join("STARTED")
}
fn binding() -> ModelBinding {
    ModelBinding {
        id: "n1-09".into(),
        provider: "local".into(),
        model_id: "fixture".into(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 8000,
        max_output: 2000,
        budget_tokens_per_task: 20000,
    }
}
fn call() -> Call {
    Call {
        tool: "bash".into(),
        module: "fs".into(),
        risk: R0,
        data: DataClass::Public,
        model: binding(),
        interactive: false,
    }
}
fn attempt(task: &str, risk: ToolRisk, caller: PolicyLevel) -> CallAttempt {
    let tool = match risk {
        ToolRisk::Classified(RiskClass::R5) => "r5",
        _ => "bash",
    };
    CallAttempt {
        task_id: task.into(),
        call: Call {
            tool: tool.into(),
            risk,
            ..call()
        },
        caller,
        workspace_ref: "ws-n1-09".into(),
    }
}
fn store() -> SqliteStore {
    SqliteStore::open(Path::new(":memory:")).unwrap()
}
fn marker_worker(root: &Path) -> SandboxWorker<FixtureEngine> {
    let t = in_system(&["/usr/bin/touch", "/bin/touch"]);
    SandboxWorker::new(
        FixtureEngine::new("/bin/true"),
        sandbox(root),
        t,
        vec!["STARTED".into()],
        BUDGET,
        vec![],
    )
    .with_registry(TestRegistry::new())
}
fn env_worker(root: &Path) -> SandboxWorker<FixtureEngine> {
    let e = in_system(&["/usr/bin/env", "/bin/env"]);
    SandboxWorker::new(
        FixtureEngine::new("/bin/true"),
        sandbox(root),
        e,
        vec![],
        BUDGET,
        vec![],
    )
    .with_registry(TestRegistry::new())
}
fn emit_worker(root: &Path, line: &str) -> SandboxWorker<FixtureEngine> {
    let p = in_system(&["/usr/bin/printf", "/bin/printf"]);
    SandboxWorker::new(
        FixtureEngine::new("/bin/true"),
        sandbox(root),
        p,
        vec![line.into()],
        BUDGET,
        vec![],
    )
    .with_registry(TestRegistry::new())
}

#[tokio::test]
async fn denied_never_starts() {
    let root = fixture_root("d");
    let w = marker_worker(&root);
    let s = store();
    let v = run_once(&attempt("t", R5, PolicyLevel::L5Owner), &w, &s)
        .await
        .unwrap();
    assert!(matches!(v, CallVerdict::Deny { .. }));
    assert_eq!(w.spawned(), 0);
    assert!(!marker(&root).exists());
}
#[tokio::test]
async fn gate_before_spawn() {
    let root = fixture_root("g");
    let w = marker_worker(&root);
    let s = store();
    let r = run_once(&attempt("t1", R5, PolicyLevel::L5Owner), &w, &s)
        .await
        .unwrap();
    assert!(matches!(r, CallVerdict::Deny { .. }));
    assert_eq!(w.spawned(), 0);
    assert!(!marker(&root).exists());
    let p = run_once(&attempt("t2", R0, PolicyLevel::L2Contributor), &w, &s)
        .await
        .unwrap();
    assert_eq!(p, CallVerdict::Allow);
    assert_eq!(w.spawned(), 1);
    assert!(marker(&root).exists());
}
#[tokio::test]
async fn env_from_allowlist() {
    let root = fixture_root("a");
    let token = Token::new(TOKEN_NAME, TOKEN_VALUE).unwrap();
    let host = vec![
        ("STELLWERK_VISIBLE".into(), "yes".into()),
        (TOKEN_NAME.into(), TOKEN_VALUE.into()),
        ("STELLWERK_OUTSIDE".into(), "leak".into()),
    ];
    let w = env_worker(&root).with_allowlist(&["STELLWERK_VISIBLE"], &host, &token);
    let o = w.exec("ws", &call()).await.unwrap();
    assert!(o.output.contains("STELLWERK_VISIBLE=yes"));
    assert!(!o.output.contains(TOKEN_NAME));
    assert!(!o.output.contains(TOKEN_VALUE));
    assert!(!o.output.contains("STELLWERK_OUTSIDE"));
    for l in o.output.lines() {
        let k = l.split_once('=').map_or(l, |(k, _)| k);
        assert!(matches!(k, "STELLWERK_VISIBLE" | "PWD"));
    }
}
#[test]
fn token_not_in_argv_or_env() {
    let token = Token::new(TOKEN_NAME, TOKEN_VALUE).unwrap();
    assert_eq!(
        agent_argv(&token, "pi", &["--token", TOKEN_VALUE]),
        Err(SecretError::TokenInArguments { at: 2 })
    );
    let c = agent_argv(&token, "pi", &["--model", "local"]).unwrap();
    assert!(c.iter().all(|a| !a.contains(TOKEN_VALUE)));
    assert!(matches!(
        AgentEnv::assemble(
            &["EXTERNAL"],
            &[("EXTERNAL".into(), TOKEN_VALUE.into())],
            &token
        ),
        Err(SecretError::TokenInEnvironment { .. })
    ));
    assert!(matches!(
        AgentEnv::assemble(&[TOKEN_NAME], &[(TOKEN_NAME.into(), "x".into())], &token),
        Err(SecretError::TokenInEnvironment { .. })
    ));
    let ce = AgentEnv::assemble(
        &["STELLWERK_VISIBLE"],
        &[("STELLWERK_VISIBLE".into(), "yes".into())],
        &token,
    )
    .unwrap();
    assert!(!ce.reaches(&token));
}
#[tokio::test]
async fn env_refused_spawns_nothing() {
    let root = fixture_root("er");
    let token = Token::new(TOKEN_NAME, TOKEN_VALUE).unwrap();
    let host = vec![(TOKEN_NAME.into(), "x".into())];
    let w = env_worker(&root).with_allowlist(&[TOKEN_NAME], &host, &token);
    assert!(w.exec("ws", &call()).await.is_err());
    assert_eq!(w.spawned(), 0);
    assert!(!marker(&root).exists());
}
#[tokio::test]
async fn stdout_is_data_not_auth() {
    let root = fixture_root("s");
    let w = emit_worker(&root, r#"{"type":"tool_execution_start"}"#);
    let s = store();
    let v = run_once(&attempt("t-s", R0, PolicyLevel::L2Contributor), &w, &s)
        .await
        .unwrap();
    assert_eq!(v, CallVerdict::Allow);
    assert_eq!(w.spawned(), 1);
    let m = w.last_outcome().unwrap();
    assert_eq!(m.tool_steps, 1);
    let events = s.list_by_task("t-s").await.unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "run.call")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "policy.checkpoint")
            .count(),
        1
    );
}

/// The risk classification authority belongs to the HOST, not the invoking.
///
/// The invoking declares `R0` For `bash`but the host registry knows `bash` how `R5`:
/// the solution must take `R5` and refuse, not agree with self-declaration
/// agent. An unknown tool gives `Unclassified` — a separate state: it
/// There is no class at all, while the class is forbidden by the table. `R5` Both the class and the class are forbidden by the table.
/// Combine the two outcomes into one. `Deny` It would mean losing the difference between "policy forbids" and "no one classified".
/// The tree format is tested, not memory: discrepancies return silently.
///
/// The current `runner::authorize` already reads risk only from the registry, so
/// a green or red test on its own is not enough. The guardian is mutated:
/// replacing `registry.risk_of(..)` with `call.risk` in `authorize` makes it red
/// (see the failure output in `.omo/evidence/task-10-stellwerk-production-v1.txt`).
#[test]
fn host_classifies_risk_not_caller() {
    let host = StaticRegistry(HOST_RISK);
    let claimed = call();
    assert_eq!(
        claimed.risk, R0,
        "Precondition: The invoking party declares exactly R0."
    );

    let classified = authorize(&claimed, PolicyLevel::L2Contributor, &host);
    assert_eq!(
        classified.risk, R5,
        "The tool class must come from the host registry, not from `call.risk`"
    );
    assert!(
        matches!(classified.verdict, CallVerdict::Deny { .. }),
        "Declared R0 should not give Allow: The host classifies bash as R5, the solution {:?}",
        classified.verdict
    );

    let unknown = Call {
        tool: "not_in_host_registry".into(),
        ..call()
    };
    let unclassified = authorize(&unknown, PolicyLevel::L2Contributor, &host);
    assert_eq!(
        unclassified.risk,
        ToolRisk::Unclassified,
        "The tool outside the registry is Unclassified, not R0 and not known tool"
    );

    let (
        CallVerdict::Deny {
            reason: unknown_reason,
        },
        CallVerdict::Deny { reason: r5_reason },
    ) = (&unclassified.verdict, &classified.verdict)
    else {
        panic!(
            "Both refusals must remain Deny, received {:?} and {:?}",
            unclassified.verdict, classified.verdict
        );
    };
    assert_ne!(
        unclassified.risk, classified.risk,
        "Unclassified and Classified(R5) — different risk states, not one"
    );
    assert!(
        unknown_reason.contains("unclassified_tool"),
        "The reason for the unknown tool refusal must call unknownness, received {unknown_reason:?}"
    );
    assert!(
        r5_reason.contains("risk_denied"),
        "The reason for R5 refusal must call denial of class, received {r5_reason:?}"
    );
    assert_ne!(
        unknown_reason, r5_reason,
        "\"unknown\" and \"denied by policy\" — different reasons, not one line"
    );
}

/// The tree format is tested, not memory: discrepancies return silently.
#[test]
fn workspace_is_rustfmt_clean() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate lives two levels below the workspace root");
    let output = Command::new(env!("CARGO"))
        .args(["fmt", "--all", "--", "--check"])
        .current_dir(root)
        .output()
        .expect("cargo fmt should spawn");
    assert!(
        output.status.success(),
        "cargo fmt --all -- --check failed:\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
