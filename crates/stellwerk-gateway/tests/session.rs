//! The call routing in session: what is allowed, what is denied, and what is in the receipt
//! (M3-11b RED). `handle` — a dummy: four scenarios fail, the run compiles;
//! implementation — M3/packet-12. Questions, timeouts, and failures — 11c.
//!
//! The module takes a public API, not `#[path]`, and
//! it would have left the export unverified (F-14).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use stellwerk_core::contract::{DataClass, ModelBinding, PolicyLevel, RetentionClass, RiskClass};
use stellwerk_gateway::gate::{CallRequest, Verdict};
use stellwerk_gateway::mount::MountPlan;
use stellwerk_gateway::permission::ToolRisk;
use stellwerk_gateway::session::{drive, Session, TokenCalibration, ToolBackend, ToolError};

/// the only tool in the plan: everything that is not there, outside the installation.
const MOUNTED: &str = "read_file";

/// Verification of seam: accepts calls and remembers who called. Count is mandatory —
/// "not called" is unprovable if not visible that it was not called.
struct Fake {
    /// who was called, in order: empty — never called once.
    invoked: Mutex<Vec<String>>,
}

impl Fake {
    /// forging without calls. The tool's answer is irrelevant and always the same: its content is checked, here it is important only WHO is summoned.
    /// the tool's content is checked together with failures, here it is important only WHO is summoned.
    fn new() -> Self {
        Self {
            invoked: Mutex::new(Vec::new()),
        }
    }

    /// who was called, in order of calls.
    fn seen(&self) -> Vec<String> {
        self.invoked
            .lock()
            .expect("The mutex is already initialized.")
            .clone()
    }
}

impl ToolBackend for Fake {
    /// record the name of the tool and deliver the known output in advance.
    fn invoke(
        &self,
        tool: &str,
        _input: &str,
    ) -> Pin<Box<dyn Future<Output = Result<String, ToolError>> + Send + '_>> {
        let invoked = &self.invoked;
        let tool = tool.to_owned();
        Box::pin(async move {
            invoked
                .lock()
                .expect("The mutex is already initialized.")
                .push(tool);
            Ok("Output".to_owned())
        })
    }
}

/// session donor: one tool is mounted, risks and permissions are not checked.
fn session() -> Session {
    Session {
        id: "run-11b".into(),
        plan: MountPlan {
            mounted: vec![MOUNTED.into()],
            skipped: Vec::new(),
        },
        caller: PolicyLevel::L5Owner,
        budget_tokens: 43_000,
        token_calibration: Some(TokenCalibration {
            provider: "neuraldeep".into(),
            model_id: "m".into(),
            tokens_per_byte: 1.0,
            measured_at: "2026-09-29T00:00:00Z".into(),
            source: "test".into(),
        }),
        calls: 0,
        subagent_depth: 0,
        root: std::env::temp_dir().join("m3-11b"),
    }
}

/// Requestor: The interactive component is intentionally enabled. Then the refusal can be explained only by risk or authority, not by "asking someone".
/// or permissions, not by "asking someone". `Suspended` cannot pass as
/// itself `Deny` in any of the scenarios below.
fn request() -> CallRequest {
    CallRequest {
        tool: MOUNTED.into(),
        module: "reg".into(),
        risk: ToolRisk::Classified(RiskClass::R0),
        caller: PolicyLevel::L5Owner,
        data: DataClass::Public,
        model: ModelBinding {
            id: "b".into(),
            provider: "neuraldeep".into(),
            model_id: "m".into(),
            data_class: DataClass::Public,
            retention: RetentionClass::FirstParty,
            context_window: 200_000,
            max_output: 8_000,
            budget_tokens_per_task: 43_000,
        },
        interactive: true,
    }
}

#[test]
fn unknown_tool_is_denied_before_the_backend_ever_sees_it() {
    // Given: tool `curl` No in the installation, risk R0 and owner's rights in order
    // — refuse can only be the installation. Then: `Deny` with an empty reason, and the seam has not been fixed
    // any call. List is empty — evidence; "probably, not"
    // The defect is called a defect even when it is outside the plan.
    // It would not catch anything.
    let mut s = session();
    let fake = Fake::new();
    let req = CallRequest {
        tool: "curl".into(),
        ..request()
    };
    let out =
        drive(s.handle(&req, &fake)).expect("The refusal is an successful passage, not a failure.");
    let Verdict::Deny { reason } = &out.verdict else {
        panic!("The tool is a refusal, received. {:?}", out.verdict);
    };
    assert!(
        !reason.trim().is_empty(),
        "Deny without reason to the agent not to say what to do"
    );
    assert!(
        fake.seen().is_empty(),
        "Tool outside the plan: {:?}",
        fake.seen()
    );
}

#[test]
fn deny_for_insufficient_level_still_leaves_a_receipt() {
    // Given: R3 with the permissions specified in the contract. `Deny`But the receipt is required — it is also a fact that it must be included in the flow, otherwise it will be rejected.
    // The check is required — it is also a fact that it must be included in the flow, otherwise it will be rejected.
    // Attempts are not visible in the investigation. The receipt should state the exact refusal: "quietly".
    // A try and a quiet success would look the same in the flow.
    let mut s = session();
    s.caller = PolicyLevel::L2Contributor;
    let fake = Fake::new();
    let req = CallRequest {
        risk: ToolRisk::Classified(RiskClass::R3),
        // Level is the same in the session and the request: a discrepancy made it ambiguous.
        // A scenario would be unclear.
        caller: s.caller,
        ..request()
    };
    // The premise of the scenario is taken from the predicate of the contract, not from a fictitious table:
    // If R3 had asked for less, the refusal would have been for some other reason.
    assert!(
        s.caller < RiskClass::R3.required_level(),
        "L2Contributor is not lower than the required for R3: the level of refusal would not be"
    );
    let out = drive(s.handle(&req, &fake)).expect("Refusal by rights — successful passage");
    assert!(
        matches!(&out.verdict, Verdict::Deny { .. }),
        "Permission is lacking, but received {:?}",
        out.verdict
    );
    let Some(receipt) = &out.receipt else {
        panic!("Refusal without receipt — as if it was not even called: {out:?}");
    };
    assert!(
        matches!(&receipt.verdict, Verdict::Deny { .. }),
        "In the receipt, the refusal should be, not the success: {receipt:?}"
    );
    assert!(
        fake.seen().is_empty(),
        "Forbidden not to call: {:?}",
        fake.seen()
    );
}

#[test]
fn r5_is_denied_at_once_and_leaves_no_question_behind() {
    // Given: R5 even in the interactive run. Then: `Deny`, but not
    // `Suspended` and not `Ask` — it's not worth asking and there's nothing to answer, and "forbidden"
    // the cut-off should not look like "no one answered" (V4). The cut-off is about R5: the verdict of R3/R4
    // , and the cut-off `Ask` They are disassembled in `decide`here would make the solutions of V1/V4 dead code.
    // How many times
    let mut s = session();
    let fake = Fake::new();
    let req = CallRequest {
        risk: ToolRisk::Classified(RiskClass::R5),
        ..request()
    };
    let out =
        drive(s.handle(&req, &fake)).expect("The refusal is an successful passage, not a failure.");
    assert!(
        matches!(&out.verdict, Verdict::Deny { .. }),
        "R5 is rejected immediately, received {:?}",
        out.verdict
    );
    assert!(
        !matches!(&out.verdict, Verdict::Suspended),
        "«forbidden» and «no one did not answer» — different states (V4)"
    );
    assert!(fake.seen().is_empty(), "R5 doesn't call: {:?}", fake.seen());
}

#[test]
fn an_allowed_call_yields_exactly_one_receipt_and_counts_itself() {
    // Given: mounted R0 with owner rights — permission granted without question. Then:
    // Exactly ONE call, exactly ONE receipt, `calls` = 1. Success without trace
    // indistinguishable from call that was not made, but untriggered call —
    // untriggered call.
    let mut s = session();
    let fake = Fake::new();
    let req = request();
    let out = drive(s.handle(&req, &fake)).expect("A successful call is success.");
    assert_eq!(
        out.verdict,
        Verdict::Allow,
        "R0 is authorized by the owner."
    );
    assert_eq!(
        fake.seen(),
        [MOUNTED.to_owned()],
        "An instrument is called exactly once."
    );
    assert_eq!(s.calls, 1, "An invisible call is not considered.");
    let Some(receipt) = &out.receipt else {
        panic!("Without a receipt, the call did not occur. {out:?}");
    };
    assert_eq!(
        receipt.verdict,
        Verdict::Allow,
        "In the receipt — the decision on the call."
    );
    assert_eq!(
        receipt.tool, MOUNTED,
        "The receipt describes exactly this call."
    );
}

/// The future, ready only after waking up: on the first poll, it gives
/// waker to the second stream and returns `Pending`, and the stream wakes it up
/// and only then sets the readiness flag. The readiness counter is outside
/// so that the test can distinguish between waiting for the alarm and busy-poll.
struct WakesOnce {
    /// The alarm feature is set before `wake`, otherwise the awakened
    /// executor would have already queried the future and would have seen `Pending`.
    woken: Arc<AtomicBool>,
    /// asked future — outside, so that it would see them. `drive` The second stream is already running: spawning it again on a false awakening is not possible.
    polls: Arc<AtomicUsize>,
    /// The second stream is already running: spawning it again on a false awakening is not possible.
    spawned: bool,
}

impl Future for WakesOnce {
    type Output = &'static str;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<&'static str> {
        let this = self.get_mut();
        this.polls.fetch_add(1, Ordering::SeqCst);
        if !this.spawned {
            this.spawned = true;
            let waker = cx.waker().clone();
            let woken = Arc::clone(&this.woken);
            std::thread::spawn(move || {
                // Pause does not replace awakening, but postpones it inevitably after.
                // Otherwise `Pending`: and `wake` could have come before
                // the execution would have woken up, and the test would not have recognized the waiting as busy-poll.
                std::thread::sleep(std::time::Duration::from_millis(50));
                woken.store(true, Ordering::SeqCst);
                waker.wake();
            });
            return Poll::Pending;
        }
        if this.woken.load(Ordering::SeqCst) {
            Poll::Ready("Woken up.")
        } else {
            Poll::Pending
        }
    }
}

#[test]
fn woken_task_continues_after_waker_replacement() {
    // Given: task, waker replaced by live `drive`: on the first poll
    // it returns it to the second thread and returns `Pending`, and `Ready` only
    // after `wake`. When: `drive` polls it. Then: the task continues execution
    // until the value, and polls few times — the executor waits for the waker,
    // not for `yield_now`, which would hide the loss of woken state. The guardian
    // is needed because a lost `wake` at `park` is not a drop, but a permanent silence:
    // `recv_timeout` turns it into a refusal with a reason, not into a hung state.
    let polls = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    let future = WakesOnce {
        woken: Arc::new(AtomicBool::new(false)),
        polls: Arc::clone(&polls),
        spawned: false,
    };
    std::thread::spawn(move || {
        let _ = tx.send(drive(future));
    });
    let out = rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("Drive didn't return within 5 seconds: the awakening was lost — the waker didn't wake up the executor.");
    assert_eq!(out, "Woken up.", "future was not driven to its value");
    let seen = polls.load(Ordering::SeqCst);
    assert!(
        seen <= 100,
        "future was polled {seen} one alarm clock: busy-poll, not a wait for awakening"
    );
}
