//! N2-00b: Call resolution — Before effect; first not-`Allow` Stops the flow. Negative test: called, no effect, tail not requested.

use std::path::{Path, PathBuf};
use std::time::Duration;

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore};
use stellwerk_task::m5::sandbox_bwrap::Sandbox;
use stellwerk_task::m5::FixtureEngine;
use stellwerk_task::orchestrator::SandboxWorker;
use stellwerk_task::runner::{
    run_gated, Call, CallAttempt, CallVerdict, GatedPass, RiskRegistry, Worker,
};

const WINDOW: Duration = Duration::from_secs(60);
const BUDGET: Duration = Duration::from_secs(30);

/// Trusted Registry: The class gets instantiated here, not from self-declaration. `call.risk`.
struct TestRegistry;

impl RiskRegistry for TestRegistry {
    fn risk_of(&self, tool: &str, module: &str) -> Result<ToolRisk, PermissionError> {
        let missing = || PermissionError::TableIncomplete {
            risk: RiskClass::R0,
        };
        if module != "fs" {
            return Err(missing());
        }
        match tool {
            "bash" => Ok(ToolRisk::Classified(RiskClass::R0)),
            "r2" => Ok(ToolRisk::Classified(RiskClass::R2)),
            "r5" => Ok(ToolRisk::Classified(RiskClass::R5)),
            _ => Err(missing()),
        }
    }
}

/// Broken Channel: The registry responds to each request with an error — refusal, not intentionally. `Allow`.
struct BrokenRegistry;

impl RiskRegistry for BrokenRegistry {
    fn risk_of(&self, _tool: &str, _module: &str) -> Result<ToolRisk, PermissionError> {
        Err(PermissionError::TableIncomplete {
            risk: RiskClass::R5,
        })
    }
}

fn fixture_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sw-n2-00b-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    root
}

fn sandbox(root: &Path) -> Sandbox {
    let work = root.join("work");
    let tmp = root.join("tmp");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let read_only = ["/usr", "/bin", "/lib", "/lib64", "/etc"]
        .iter()
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .collect();
    Sandbox {
        work,
        tmp,
        read_only,
        window: WINDOW,
    }
}

fn marker(root: &Path) -> PathBuf {
    root.join("work").join("STARTED")
}

fn binding() -> ModelBinding {
    ModelBinding {
        id: "n2-00b".into(),
        provider: "local".into(),
        model_id: "fixture".into(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 8000,
        max_output: 2000,
        budget_tokens_per_task: 20000,
    }
}

/// `risk: Unclassified` All statuses of a task in order of record.
fn call(task: &str, tool: &str, interactive: bool) -> CallAttempt {
    CallAttempt {
        task_id: task.into(),
        call: Call {
            tool: tool.into(),
            module: "fs".into(),
            risk: ToolRisk::Unclassified,
            data: DataClass::Public,
            model: binding(),
            interactive,
        },
        caller: PolicyLevel::L5Owner,
        workspace_ref: "ws-n2-00b".into(),
    }
}

fn worker(root: &Path, registry: impl RiskRegistry + 'static) -> SandboxWorker<FixtureEngine> {
    let touch = ["/usr/bin/touch", "/bin/touch"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .unwrap();
    SandboxWorker::new(
        FixtureEngine::new("/bin/true"),
        sandbox(root),
        touch,
        vec!["STARTED".into()],
        BUDGET,
        vec![],
    )
    .with_registry(registry)
}

fn harness(tag: &str) -> (PathBuf, SandboxWorker<FixtureEngine>, SqliteStore) {
    let root = fixture_root(tag);
    let w = worker(&root, TestRegistry);
    (root, w, SqliteStore::open(Path::new(":memory:")).unwrap())
}

fn blocked(pass: &GatedPass) -> Vec<CallVerdict> {
    match pass {
        GatedPass::Blocked(verdicts) => verdicts.clone(),
        other => panic!("Expected Blocked, received. {other:?}"),
    }
}

async fn status(s: &SqliteStore, task: &str) -> Option<String> {
    s.list_by_task(task)
        .await
        .unwrap()
        .first()
        .and_then(|e| e.payload.get("status").cloned())
}

/// There is no need to write the status of a task more than once.`ORDER BY ts, id`Where one task is written, multiple events are needed.
/// The answer does not revive an old package.
async fn statuses(s: &SqliteStore, task: &str) -> Vec<String> {
    s.list_by_task(task)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| e.payload.get("status").cloned())
        .collect()
}

#[tokio::test]
async fn ask_stops_the_pass_and_the_tail_is_never_requested() {
    let (_, w, s) = harness("ask");
    let requested = vec![
        call("a1", "bash", false),
        call("a2", "r2", true),
        call("a3", "r5", false),
        call("a4", "bash", false),
    ];
    let pass = run_gated(&requested, &w, &s).await.unwrap();
    assert_eq!(
        blocked(&pass),
        vec![CallVerdict::Allow, CallVerdict::Ask],
        "Processed prefix up to Ask."
    );
    assert_eq!(w.spawned(), 1, "Executed only the first request.");
    assert_eq!(status(&s, "a2").await.as_deref(), Some("Asked"));
    assert!(
        s.list_by_task("a3").await.unwrap().is_empty(),
        "a3 was not approved."
    );
    assert!(
        s.list_by_task("a4").await.unwrap().is_empty(),
        "a4 was not approved."
    );
}

/// Does not revive an old package. `Ask` Does not revive an old package. `run_gated` It holds a set of calls only in the argument.
/// It does not have any. `self` There is no static with index, so continue.
/// It's a new pass with a new set, and `Allow_B` The lock test characterizes the behavior correctly by construction, RED without modification.
/// The lock test characterizes the behavior correctly by construction, RED without modification.
///
/// The lock test characterizes the behavior correctly by construction, RED without modification.
/// The most elusive defect is untestable. The test detects the absence of a hidden state between calls — it would fall over if there were a hidden cursor/hook: hook.
/// The most elusive defect is untestable. The test detects the absence of a hidden state between calls — it would fall over if there were a hidden cursor/hook: hook. `p3`
/// It would be completed. `p3` A receipt would appear. The same tool is used for the resumption. `task_id`, which
/// The task was halted.`p2`The state was key-checked against the task.
/// It must be caught, and `spawned()` not bypass the new id.
/// One execution path: Run and Plan-Build come together, and this is visible in the receipt. `Succeeded`It is checked against the (exec counter). `STARTED`not against the general.
#[tokio::test]
async fn an_answered_ask_does_not_resume_the_old_tail() {
    let (_, w, s) = harness("resume");
    let first = [
        call("p1", "bash", false), // Allow — executed.
        call("p2", "r2", true),    // Ask — halted.
        call("p3", "bash", false), // Allow_B — tail, should not execute.
    ];
    let pass = run_gated(&first, &w, &s).await.unwrap();
    assert_eq!(
        blocked(&pass),
        vec![CallVerdict::Allow, CallVerdict::Ask],
        "original package: Allow, then Ask"
    );
    assert_eq!(w.spawned(), 1, "Executed only the first request.");
    assert_eq!(status(&s, "p2").await.as_deref(), Some("Asked"));
    assert!(
        s.list_by_task("p3").await.unwrap().is_empty(),
        "tail p3 was not requested."
    );

    // A person responded to. `Ask` tasks p2. Restart — NEW run with NEW
    // with the same set and the same index `task_id`and not continuing the old vector from index 2.
    let resumed = [call("p2", "bash", false)];
    match run_gated(&resumed, &w, &s).await.unwrap() {
        GatedPass::Completed(v) => assert_eq!(v, vec![CallVerdict::Allow]),
        other => panic!("expected Completed, received. {other:?}"),
    }
    assert_eq!(
        w.spawned(),
        2,
        "executed exactly as it was passed to the new run."
    );
    let p2 = statuses(&s, "p2").await;
    assert!(
        p2.contains(&"Asked".to_string()),
        "first run's receipt is saved, not erased: {p2:?}"
    );
    assert!(
        p2.contains(&"Succeeded".to_string()),
        "resumed call had an effect: {p2:?}"
    );
    assert!(
        s.list_by_task("p3").await.unwrap().is_empty(),
        "Allow_B from the original package was not revived by the response to Ask."
    );

    // Positive check: p3 is explicitly provided and fulfilled. Therefore, p3 is not empty.
    // p3 is empty — it's a consequence of restart, not of p3's unreliability.
    let explicit = [call("p3", "bash", false)];
    match run_gated(&explicit, &w, &s).await.unwrap() {
        GatedPass::Completed(v) => assert_eq!(v, vec![CallVerdict::Allow]),
        other => panic!("expected Completed, received. {other:?}"),
    }
    assert_eq!(w.spawned(), 3, "explicitly passed p3 was executed.");
    assert_eq!(status(&s, "p3").await.as_deref(), Some("Succeeded"));
}

#[tokio::test]
async fn deny_stops_the_pass_and_the_tail_is_never_requested() {
    let (_, w, s) = harness("deny");
    let requested = vec![
        call("b1", "bash", false),
        call("b2", "r5", false),
        call("b3", "bash", false),
    ];
    let pass = run_gated(&requested, &w, &s).await.unwrap();
    let verdicts = blocked(&pass);
    assert_eq!(verdicts.len(), 2, "End-to-end acceptance up to Deny");
    assert_eq!(verdicts[0], CallVerdict::Allow);
    match &verdicts[1] {
        CallVerdict::Deny { reason } => assert!(
            reason.contains("risk_denied"),
            "R5 — Deny from table, not Suspend: {reason}"
        ),
        other => panic!("Expected denial, received. {other:?}"),
    }
    assert_eq!(w.spawned(), 1, "Executed only the first request.");
    assert_eq!(status(&s, "b2").await.as_deref(), Some("Denied"));
    assert!(
        s.list_by_task("b3").await.unwrap().is_empty(),
        "b3 was not requested"
    );
}

#[tokio::test]
async fn suspended_stops_the_pass_and_the_tail_is_never_requested() {
    let (_, w, s) = harness("susp");
    let requested = [
        call("e1", "bash", false),
        call("e2", "r2", false),
        call("e3", "bash", false),
    ];
    let pass = run_gated(&requested, &w, &s).await.unwrap();
    assert_eq!(
        blocked(&pass),
        vec![CallVerdict::Allow, CallVerdict::Suspended]
    );
    assert_eq!(w.spawned(), 1);
    assert_eq!(status(&s, "e2").await.as_deref(), Some("Suspended"));
    assert!(s.list_by_task("e3").await.unwrap().is_empty());
}

#[tokio::test]
async fn an_all_allow_pass_completes() {
    let (root, w, s) = harness("ok");
    let requested = vec![call("c1", "bash", false), call("c2", "bash", false)];
    let pass = run_gated(&requested, &w, &s).await.unwrap();
    match pass {
        GatedPass::Completed(v) => {
            assert_eq!(v, vec![CallVerdict::Allow, CallVerdict::Allow])
        }
        other => panic!("expected Completed, received. {other:?}"),
    }
    assert_eq!(w.spawned(), 2);
    assert!(marker(&root).exists(), "Allowed calls give effect");
}

#[tokio::test]
async fn a_broken_authorization_channel_refuses_and_produces_no_effect() {
    let root = fixture_root("broken");
    let w = worker(&root, BrokenRegistry);
    let s = SqliteStore::open(Path::new(":memory:")).unwrap();
    let pass = run_gated(&[call("d1", "bash", false)], &w, &s)
        .await
        .unwrap();
    match &blocked(&pass)[..] {
        [CallVerdict::Deny { reason }] => assert!(
            reason.contains("registry_refused"),
            "Channel must be named: {reason}"
        ),
        other => panic!("Expected one Deny, received {other:?}"),
    }
    assert_eq!(w.spawned(), 0, "Worker not called: refusal before exec");
    assert!(
        !marker(&root).exists(),
        "Effect is absent on broken channel"
    );
}
