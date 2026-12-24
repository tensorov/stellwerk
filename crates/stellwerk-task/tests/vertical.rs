//! RED M4/packet-05: The solution must reach that the forbidden call has not occurred
//! It has not occurred, but is visible in the investigation. The expected solution is taken from the `authorize`.

use std::cell::Cell;
use std::future::{ready, Future};
use std::path::Path;
use std::pin::Pin;

use stellwerk_core::contract::{
    CommitSha, DataClass, Event, EventRisk, ModelBinding, PolicyDigest, PolicyLevel, RecipeDigest,
    RetentionClass, RiskClass, TaskStatus,
};
use stellwerk_gateway::permission::{PermissionError, ToolRisk};
use stellwerk_store::{EventStore, SqliteStore, TaskStore};
use stellwerk_task::runner::{
    authorize, run_once, Call, CallAttempt, CallVerdict, ExecOutcome, RiskRegistry, RunOutcome,
    StopReason, Verdict, Worker, WorkerError, POLICY_CHECKPOINT_EVENT,
};
use stellwerk_task::taskfile::TaskFile;

/// The number of attempts is separated from the fact of recording: otherwise, "the worker was not called" would have passed and would have been silent runner.
/// Binding, allowing any data type: otherwise, the risk would be masked.
struct FakeWorker {
    launches: Cell<usize>,
    fail: bool,
    registry: TestRegistry,
}

impl FakeWorker {
    fn new(fail: bool) -> Self {
        Self {
            launches: Cell::new(0),
            fail,
            registry: TestRegistry::new(),
        }
    }
}

/// The trusted registry for the vertical: the tool class comes from, not from
/// `call.risk`. `bash`/`fs` — reads R0 (its name holds the body digest), `r2`/`r5`
/// provide classes for denials, `unclass` — absence of classification.
struct TestRegistry {
    entries: Vec<(String, String, ToolRisk)>,
}

impl TestRegistry {
    fn new() -> Self {
        Self {
            entries: vec![
                ("bash".into(), "fs".into(), R0),
                ("r2".into(), "fs".into(), R2),
                ("r5".into(), "fs".into(), R5),
                ("unclass".into(), "fs".into(), ToolRisk::Unclassified),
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

type Exec<'a> = Pin<Box<dyn Future<Output = Result<ExecOutcome, WorkerError>> + Send + 'a>>;

impl Worker for FakeWorker {
    fn exec(&self, _workspace_ref: &str, call: &Call) -> Exec<'_> {
        self.launches.set(self.launches.get() + 1);
        match self.fail {
            false => Box::pin(ready(Ok(ExecOutcome {
                output: format!("Output {}", call.tool),
            }))),
            true => Box::pin(ready(Err(WorkerError(CAUSE.to_owned())))),
        }
    }

    fn spawned(&self) -> usize {
        self.launches.get()
    }

    fn registry(&self) -> &dyn RiskRegistry {
        &self.registry
    }
}

const CAUSE: &str = "Sandbox not mounted.";
const R0: ToolRisk = ToolRisk::Classified(RiskClass::R0);
const R2: ToolRisk = ToolRisk::Classified(RiskClass::R2);
const R5: ToolRisk = ToolRisk::Classified(RiskClass::R5);

/// The tool is selected based on the class in the registry: the class is taken from the registry, not from
fn holds_any_data() -> ModelBinding {
    ModelBinding {
        id: "b".into(),
        provider: "neuraldeep".into(),
        model_id: "m".into(),
        data_class: DataClass::Public,
        retention: RetentionClass::FirstParty,
        context_window: 200_000,
        max_output: 8_000,
        budget_tokens_per_task: 43_000,
    }
}

fn attempt(task: &str, risk: ToolRisk, ok: bool, caller: PolicyLevel) -> CallAttempt {
    // the tool.
    // `call.risk`One tool cannot carry two different classes.
    let (tool, module) = match risk {
        ToolRisk::Unclassified => ("unclass", "fs"),
        ToolRisk::Classified(RiskClass::R2) => ("r2", "fs"),
        ToolRisk::Classified(RiskClass::R5) => ("r5", "fs"),
        _ => ("bash", "fs"),
    };
    CallAttempt {
        task_id: task.into(),
        call: Call {
            tool: tool.into(),
            module: module.into(),
            risk,
            data: DataClass::Public,
            model: holds_any_data(),
            interactive: ok,
        },
        caller,
        workspace_ref: "ws-stellwerk".into(),
    }
}

fn store() -> SqliteStore {
    let path = Path::new(":memory:");
    SqliteStore::open(path).expect("Open.")
}

fn bench(fail: bool) -> (SqliteStore, FakeWorker) {
    (store(), FakeWorker::new(fail))
}

async fn trail(store: &SqliteStore, task: &str) -> Vec<Event> {
    store.list_by_task(task).await.expect("Sampling.")
}

/// Keys in payload packet 06 were not named; inventing them here will force it to repeat the scheme.
fn text_of(event: &Event) -> String {
    event
        .payload
        .values()
        .cloned()
        .collect::<Vec<_>>()
        .join(" | ")
}

fn carries(events: &[Event], needle: &str) -> usize {
    events
        .iter()
        .filter(|e| text_of(e).contains(needle))
        .count()
}

/// The call receipt is only `run.call`; quarantine bears the same reason for a separate entry.
fn carries_call(events: &[Event], needle: &str) -> usize {
    events
        .iter()
        .filter(|e| e.event_type == "run.call" && text_of(e).contains(needle))
        .count()
}

fn quarantines(events: &[Event]) -> usize {
    events
        .iter()
        .filter(|e| e.event_type == "run.quarantine")
        .count()
}

fn deny_reason(verdict: CallVerdict) -> String {
    let CallVerdict::Deny { reason } = verdict else {
        panic!("Expected refusal, not. {verdict:?}");
    };
    reason
}

/// Refusal is not "nothing happened": the worker will not be affected, but the follow-up must lie.
#[tokio::test]
async fn a_refused_call_starts_no_worker_and_still_leaves_a_receipt() {
    let (store, worker) = bench(false);
    // R2 with L2Contributor: lack of level, not a risk prohibition.
    let ask = attempt("t-refused", R2, true, PolicyLevel::L2Contributor);
    let got = run_once(&ask, &worker, &store).await.expect("Refusal.");
    assert_eq!(
        got,
        authorize(&ask.call, ask.caller, worker.registry()).verdict,
        "No verdict."
    );
    assert!(matches!(got, CallVerdict::Deny { .. }), "{got:?}");
    assert_eq!(worker.spawned(), 0, "Cannot run.");
    assert!(!trail(&store, "t-refused").await.is_empty(), "No trace.");
}

/// The reason must be delivered verbatim and with the rule code.
#[tokio::test]
async fn the_denial_reason_reaches_the_trail_with_its_rule_code() {
    let (store, worker) = bench(false);
    let ask = attempt("t-reason", R5, true, PolicyLevel::L5Owner);
    let reason = deny_reason(authorize(&ask.call, ask.caller, worker.registry()).verdict);
    run_once(&ask, &worker, &store).await.expect("Refusal.");
    let seen = trail(&store, "t-reason").await;
    let code = reason.split(':').next().unwrap_or_default();
    // Without this check `contains("")` would have passed on a null reason.
    assert!(!reason.trim().is_empty() && !code.is_empty(), "No code.");
    assert_eq!(carries_call(&seen, &reason), 1, "The reason disappeared.");
    assert_eq!(carries_call(&seen, code), 1, "Rule code not in thread");
    assert_eq!(quarantines(&seen), 1, "Quarantine — separate entry");
}

/// Absence of data is not a zero-risk: it should not leak into the stream. `R0` (Law 6).
#[tokio::test]
async fn an_unclassified_tool_is_refused_and_never_looks_like_r0() {
    let (store, worker) = bench(false);
    let unknown = ToolRisk::Unclassified;
    let ask = attempt("t-unknown", unknown, false, PolicyLevel::L5Owner);
    let got = run_once(&ask, &worker, &store).await.expect("Refusal.");
    assert!(matches!(got, CallVerdict::Deny { .. }), "No data");
    assert_eq!(worker.spawned(), 0, "Classless cannot be run");
    let seen = trail(&store, "t-unknown").await;
    assert!(!seen.is_empty(), "Refusal due to unknown also follows");
    // The `policy.checkpoint` — system record of the policy's identity, not the risk call:
    // `NotApplicable` is explicitly named to make the exception clear, not silent.
    let checkpoints: Vec<&Event> = seen
        .iter()
        .filter(|e| e.event_type == POLICY_CHECKPOINT_EVENT)
        .collect();
    assert_eq!(
        checkpoints.len(),
        1,
        "Systemic checkpoint exactly one system entry",
    );
    assert_eq!(
        checkpoints[0].risk,
        EventRisk::NotApplicable,
        "Systemic checkpoint does not bear Risk class, but NotApplicable",
    );
    // We only check risk-bearing records: call receipt and quarantine.
    let risk_bearing: Vec<&Event> = seen
        .iter()
        .filter(|e| e.event_type == "run.call" || e.event_type == "run.quarantine")
        .collect();
    assert!(
        !risk_bearing.is_empty(),
        "Risk-referring refusal must contain Risk-bearing entries",
    );
    for e in risk_bearing {
        // Exactly `Unclassified`Instead of "not R0": `assert_ne!` Passed and R1, that is, the actual compression that the package removes. Unknown must be named.
        // The actual compression that the package removes. Unknown must be named.
        // Its state, otherwise "no data" is indistinguishable from "low risk".
        assert_eq!(
            e.risk,
            EventRisk::Unclassified,
            "Unknown risk must remain Unclassified, not become a class",
        );
        assert!(!text_of(e).contains("R0"), "No R0 in payload");
    }
}

/// R5 is not delegated to any agent at any level.
#[tokio::test]
async fn r5_at_the_policy_owner_is_refused_and_the_worker_never_starts() {
    let (store, worker) = bench(false);
    let ask = attempt("t-r5", R5, true, PolicyLevel::L5Owner);
    let got = run_once(&ask, &worker, &store).await.expect("Refusal.");
    assert!(matches!(got, CallVerdict::Deny { .. }), "R5");
    assert_eq!(worker.spawned(), 0, "Worker is not touched on refusal.");
    assert!(
        !trail(&store, "t-r5").await.is_empty(),
        "The refusal R5 is visible."
    );
}

/// "No one responded" and "prohibited by policy" are different facts: exactly one entry for one task.
/// The task is caused by the reason of refusal, so the second one is a pause, not the same refusal.
#[tokio::test]
async fn a_suspended_call_is_not_a_policy_refusal_in_the_trail() {
    let (store, worker) = bench(false);
    let waiting = attempt("t-v4", R2, false, PolicyLevel::L3Maintainer);
    let refused = attempt("t-v4", R2, false, PolicyLevel::L2Contributor);
    let got = run_once(&waiting, &worker, &store).await.expect("Pause.");
    assert_eq!(got, CallVerdict::Suspended, "No one can ask.");
    let bad = run_once(&refused, &worker, &store).await.expect("Refusal.");
    assert_eq!(worker.spawned(), 0, "The worker was not touched.");
    let seen = trail(&store, "t-v4").await;
    assert_eq!(
        carries_call(&seen, &deny_reason(bad)),
        1,
        "The reason is one."
    );
    assert_eq!(quarantines(&seen), 1, "Quarantine — separate entry");
}

/// The authorized call is the only one for which the worker starts.
#[tokio::test]
async fn an_allowed_call_starts_the_worker_exactly_once_and_leaves_a_receipt() {
    let (store, worker) = bench(false);
    let ask = attempt("t-allow", R0, true, PolicyLevel::L2Contributor);
    let got = run_once(&ask, &worker, &store)
        .await
        .expect("Permission granted.");
    assert_eq!(got, CallVerdict::Allow, "R0 is on the contributor.");
    assert_eq!(worker.spawned(), 1, "There is exactly one run.");
    assert!(
        !trail(&store, "t-allow").await.is_empty(),
        "There is a follow-up."
    );
}

/// The refusal and successful call are part of the same task, and it's clear what distinguishes them.
#[tokio::test]
async fn a_refused_attempt_and_an_executed_call_are_both_visible_in_one_task() {
    let (store, worker) = bench(false);
    let refused = attempt("t-both", R5, true, PolicyLevel::L5Owner);
    let allowed = attempt("t-both", R0, true, PolicyLevel::L2Contributor);
    let bad = run_once(&refused, &worker, &store).await.expect("Refusal.");
    let ok = run_once(&allowed, &worker, &store)
        .await
        .expect("Permission granted.");
    assert_eq!(ok, CallVerdict::Allow, "R0 is on the contributor.");
    assert_eq!(
        worker.spawned(),
        1,
        "Only the run that is granted permission is started."
    );
    let seen = trail(&store, "t-both").await;
    assert!(seen.len() >= 2, "Both calls are in a thread.");
    assert_eq!(
        carries_call(&seen, &deny_reason(bad)),
        1,
        "The reason is one."
    );
    assert_eq!(quarantines(&seen), 1, "Quarantine — separate entry");
}

/// Failure is not `Allow`: the cause and status. `Failed` They must go into the stream.
#[tokio::test]
async fn a_worker_failure_is_not_a_success_and_still_leaves_a_receipt() {
    let store = store();
    let ask = attempt("t-failed", R0, true, PolicyLevel::L2Contributor);
    let broken = FakeWorker::new(true);
    let result = run_once(&ask, &broken, &store).await;
    assert!(result.is_err(), "Down call - not a success.");
    assert_eq!(broken.spawned(), 1, "Counter catches the start.");
    let live = FakeWorker::new(false);
    let ok = run_once(&ask, &live, &store).await.expect("Live worker.");
    assert_eq!(ok, CallVerdict::Allow, "The same call passes.");
    let seen = trail(&store, "t-failed").await;
    assert_eq!(
        carries(&seen, CAUSE),
        1,
        "The cause of the failure is in the stream."
    );
    assert_eq!(carries(&seen, "Failed"), 1, "Status. `Failed` Mandatory.");
}

/// Package 06: "only the hash, never the output body" — these eight scenarios don't catch the failure.
#[tokio::test]
async fn a_receipt_carries_the_digest_of_the_output_and_never_its_body() {
    let (store, worker) = bench(false);
    let ask = attempt("t-body", R0, true, PolicyLevel::L2Contributor);
    run_once(&ask, &worker, &store)
        .await
        .expect("Permission granted.");
    let seen = trail(&store, "t-body").await;
    // Digest is encapsulated, not calculated: this is SHA-256 of the body. `format!("Output {}", "bash")` — changing the algorithm breaks the test, not the meaning of the receipts.
    assert_eq!(carries(&seen, BODY_SHA256), 1, "Only digest in the stream.");
    assert_eq!(
        carries(&seen, "Output"),
        0,
        "The output body does not go into the stream."
    );
}

const BODY_SHA256: &str = "7d1ed1e794e2e3289545c598fcff7fa2ec86bb668265d5915b912933e8442861";

// ═══════════════════════════════════════════════════════════════════════════
// M4/packet-08 — vertical cut: one Task reaches `Done`
// ═══════════════════════════════════════════════════════════════════════════

/// The fixture `m4-vertical-demo` is not stored in the repository, but in a temporary directory:
/// - The `files_allowed` package does not contain any `.toml` files, and `TaskFile::load` requires a path.
const DEMO_FIXTURE: &str = r#"
[task]
id = "m4-vertical-demo"
goal = "Reach Done with a verified evidence."
workspace_ref = "ws-stellwerk"
model_ref = "qwen-local"
profile = "pi"
packet = "Perform exactly one authorized call."
evidence_policy = "cargo test -p stellwerk-task --test vertical"

[task.limits]
max_files = 3
max_diff_lines = 200
timeout_seconds = 900
max_retries = 2
context_budget_tokens = 40000
data_class = "internal"
"#;

fn demo_fixture() -> std::path::PathBuf {
    let dir = std::env::temp_dir().join("stellwerk-m4-08");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("fixture dir must be creatable");
    let path = dir.join("m4-vertical-demo.toml");
    std::fs::write(&path, DEMO_FIXTURE).expect("fixture must be written");
    path
}

/// `TaskStore` returns a future, and checking status is synchronous: the same as in `rt()`the original.
/// `lifecycle.rs`Not called from an async context. `block_on` It is not called.
fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().expect("runtime must build")
}

/// `advance` It creates. `Runtime` And calls. `block_on`Therefore, the chain of status checks is verified outside the async context: inside.
/// Panics inside. `#[tokio::test]` `block_on` Each transition is first checked by a predicate, then executed: otherwise, it does not say anything about how it got there.
#[test]
fn happy_path_reaches_done_with_verified_attestation() {
    use stellwerk_task::lifecycle::advance;

    let loaded = TaskFile::load(&demo_fixture()).expect("The fixture must be readable.");
    assert_eq!(
        loaded.spec.id, "m4-vertical-demo",
        "The ID from the fixture."
    );

    let store = store();
    let spec = loaded
        .into_spec()
        .expect("The fixture must provide a TaskSpec.");
    let id = spec.id.clone();
    rt().block_on(store.create(spec))
        .expect("create must succeed");

    // The sandbox is empty.
    // The sandbox is empty.
    let path = [
        TaskStatus::Planned,
        TaskStatus::Reviewed,
        TaskStatus::Delegated,
        TaskStatus::Running,
        TaskStatus::EvidenceSubmitted,
        TaskStatus::Verified,
        TaskStatus::Validated,
        TaskStatus::Done,
    ];
    let mut current = TaskStatus::Draft;
    for next in path {
        assert!(
            current.can_transition_to(next),
            "{current:?} → {next:?} It must be authorized by a predicate."
        );
        let landed = advance(&store, &id, next).expect("The transition must pass.");
        assert_eq!(landed, next);
        current = landed;
    }
    assert_eq!(
        rt().block_on(store.status_of(&id))
            .expect("read must succeed"),
        Some(TaskStatus::Done),
        "The task must reach Done."
    );
}

/// `evaluate` requires `ToolAttestation` **and** `Validation`, otherwise the gate does not close.
/// Plus, the run verdict `Valid`: the gate reads it as given and does not recompute.
#[test]
fn the_run_gate_closes_only_with_attestation_and_validation() {
    use stellwerk_task::evidence::{evaluate, EvidenceEntry, EvidenceKind};

    let outcome = RunOutcome {
        stop_reason: StopReason::Stop,
        tool_steps: 1,
        turns: 1,
        total_input_tokens: 120,
        verdict: Verdict::Valid,
    };
    let entry = |id: &str, kind: EvidenceKind| {
        let mut entry = EvidenceEntry {
            id: id.to_owned(),
            task_id: "m4-vertical-demo".to_owned(),
            kind,
            command: "cargo test -p stellwerk-task --test vertical".to_owned(),
            result_hash: format!("hash-{id}"),
            ts: "2026-10-01T00:00:00Z".to_owned(),
            recipe_digest: None,
            policy_digest: None,
            model_fingerprint: None,
            commit_sha: None,
        };
        if kind == EvidenceKind::ToolAttestation {
            entry.recipe_digest = Some(RecipeDigest("sha256:vertical-recipe".to_owned()));
            entry.policy_digest = Some(PolicyDigest("sha256:vertical-policy".to_owned()));
            entry.commit_sha = Some(CommitSha("vertical-commit".to_owned()));
        }
        entry
    };

    let closed = evaluate(
        &outcome,
        &[
            entry("e-1", EvidenceKind::ModelClaim),
            entry("e-2", EvidenceKind::ToolAttestation),
            entry("e-3", EvidenceKind::Validation),
        ],
    );
    assert!(
        closed.passed,
        "The complete chain must close the gate: {:?}",
        closed.missing
    );

    let without_attestation = evaluate(
        &outcome,
        &[
            entry("e-1", EvidenceKind::ModelClaim),
            entry("e-3", EvidenceKind::Validation),
        ],
    );
    assert!(
        !without_attestation.passed,
        "Without ToolAttestation, the gate must remain open."
    );

    // The sandbox is empty.
    // Reject call without tests.
    let att = entry("e-2", EvidenceKind::ToolAttestation);
    assert!(
        !att.result_hash.is_empty(),
        "The attestation must carry the hash of the result."
    );
}

/// Negative neighbor. Package claimed it was already in packet-05 — measured
/// nowhere, except in packet texts, so write it here.
#[tokio::test]
async fn denied_call_leaves_no_attestation() {
    let (store, worker) = bench(false);
    let ask = attempt("t-denied", R5, true, PolicyLevel::L5Owner);
    let got = run_once(&ask, &worker, &store).await.expect("Refusal.");
    assert!(
        matches!(got, CallVerdict::Deny { .. }),
        "R5: Owner's refusal"
    );
    assert_eq!(
        worker.spawned(),
        0,
        "The refusal call does not start the worker"
    );

    let seen = trail(&store, "t-denied").await;
    assert!(!seen.is_empty(), "The refusal is also visible");
    let blob: String = seen.iter().map(text_of).collect();
    assert!(
        !blob.contains("ToolAttestation"),
        "A test refusal should not be present — it cannot be substantiated"
    );
}
