//! E-03: durable claim/lease/ack/nack, expiry requeue, stale-owner refusal,
//! and bounded dead-lettering.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use stellwerk_task::queue::{FleetQueue, QueueError, QueueState};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "stellwerk-fleet-queue-{}-{tag}-{nanos}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch");
        Self(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("queue.db")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn lease(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

#[test]
fn claim_then_ack_marks_job_acked_and_only_one_worker_gets_it() {
    let scratch = Scratch::new("ack");
    let queue = FleetQueue::open(&scratch.db()).expect("open queue");
    let queued = queue
        .enqueue("job-1", "task-1", r#"{"n":1}"#, 3)
        .expect("enqueue");
    assert_eq!(queued.state, QueueState::Queued);
    assert_eq!(queued.attempts, 0);
    assert!(queue.enqueue("job-1", "task-x", "{}", 3).is_err());

    let claimed = queue
        .claim("worker-a", 100, lease(20))
        .expect("claim")
        .expect("one queued job");
    assert_eq!(claimed.id, "job-1");
    assert_eq!(claimed.state, QueueState::Leased);
    assert_eq!(claimed.owner.as_deref(), Some("worker-a"));
    assert_eq!(claimed.lease_expires_at, Some(120));
    assert_eq!(claimed.attempts, 1);
    assert_eq!(
        queue
            .claim("worker-b", 101, lease(20))
            .expect("second claim"),
        None,
        "one job cannot be leased by two workers"
    );

    let acked = queue.ack("job-1", "worker-a", 105).expect("ack in lease");
    assert_eq!(acked.state, QueueState::Acked);
    assert_eq!(acked.owner, None);
    assert_eq!(acked.lease_expires_at, None);
    assert_eq!(acked.attempts, 1);
    assert_eq!(
        queue
            .claim("worker-b", 106, lease(20))
            .expect("nothing queued"),
        None
    );
}

#[test]
fn expired_lease_requeues_same_job_and_next_worker_takes_it() {
    let scratch = Scratch::new("expiry");
    let queue = FleetQueue::open(&scratch.db()).expect("open queue");
    queue
        .enqueue("job-1", "task-1", "payload", 3)
        .expect("enqueue");

    let first = queue
        .claim("worker-a", 100, lease(10))
        .expect("claim")
        .expect("job");
    assert_eq!(first.attempts, 1);
    assert_eq!(first.lease_expires_at, Some(110));

    let second = queue
        .claim("worker-b", 110, lease(10))
        .expect("claim after expiry")
        .expect("requeued job");
    assert_eq!(
        second.id, "job-1",
        "retry must reuse the queued job, not duplicate it"
    );
    assert_eq!(second.owner.as_deref(), Some("worker-b"));
    assert_eq!(second.attempts, 2);
    assert_eq!(second.lease_expires_at, Some(120));
    assert_eq!(second.state, QueueState::Leased);
}

#[test]
fn stale_owner_cannot_ack_after_reassignment_or_after_expiry() {
    let scratch = Scratch::new("stale");
    let queue = FleetQueue::open(&scratch.db()).expect("open queue");
    queue
        .enqueue("job-1", "task-1", "payload", 3)
        .expect("enqueue");
    queue.claim("worker-a", 100, lease(10)).expect("claim a");
    queue
        .claim("worker-b", 110, lease(10))
        .expect("expire and claim b")
        .expect("job");

    assert_eq!(
        queue.ack("job-1", "worker-a", 111),
        Err(QueueError::LeaseLost {
            job_id: "job-1".to_owned(),
            owner: "worker-a".to_owned(),
        }),
        "stale owner cannot ack a job now leased by worker-b"
    );
    assert_eq!(
        queue.get("job-1").expect("get").expect("job").state,
        QueueState::Leased
    );

    assert_eq!(
        queue.ack("job-1", "worker-b", 121),
        Err(QueueError::NotLeased {
            job_id: "job-1".to_owned(),
            state: QueueState::Queued,
        }),
        "an expired lease is requeued even when nobody claims yet"
    );
    let current = queue.get("job-1").expect("get").expect("job");
    assert_eq!(current.state, QueueState::Queued);
    assert_eq!(current.owner, None);
    assert_eq!(current.attempts, 2);
    assert_eq!(current.lease_expires_at, None);
}

#[test]
fn retries_are_bounded_and_exhausted_job_goes_dead() {
    let scratch = Scratch::new("bounded");
    let queue = FleetQueue::open(&scratch.db()).expect("open queue");
    queue
        .enqueue("job-1", "task-1", "payload", 2)
        .expect("enqueue");

    let first = queue
        .claim("worker-a", 100, lease(10))
        .expect("claim 1")
        .expect("job");
    assert_eq!(first.attempts, 1);
    let second = queue
        .claim("worker-b", 110, lease(10))
        .expect("claim 2")
        .expect("job");
    assert_eq!(second.attempts, 2);
    assert_eq!(second.max_attempts, 2);

    assert_eq!(
        queue
            .claim("worker-c", 125, lease(10))
            .expect("after second expiry"),
        None,
        "exhausted job must not be claimed again"
    );
    let dead = queue.get("job-1").expect("get").expect("job");
    assert_eq!(dead.state, QueueState::Dead);
    assert_eq!(dead.attempts, 2);
    assert_eq!(dead.owner, None);
    assert_eq!(dead.lease_expires_at, None);
    assert!(matches!(
        queue.ack("job-1", "worker-b", 126),
        Err(QueueError::NotLeased {
            state: QueueState::Dead,
            ..
        })
    ));
}

#[test]
fn nack_requeues_until_budget_then_dead_letters() {
    let scratch = Scratch::new("nack");
    let queue = FleetQueue::open(&scratch.db()).expect("open queue");
    queue
        .enqueue("job-1", "task-1", "payload", 2)
        .expect("enqueue");

    queue
        .claim("worker-a", 100, lease(10))
        .expect("claim")
        .expect("job");
    let requeued = queue.nack("job-1", "worker-a", 102).expect("nack first");
    assert_eq!(requeued.state, QueueState::Queued);
    assert_eq!(requeued.attempts, 1);
    assert_eq!(requeued.owner, None);

    queue
        .claim("worker-b", 103, lease(10))
        .expect("claim")
        .expect("job");
    let dead = queue.nack("job-1", "worker-b", 104).expect("nack final");
    assert_eq!(
        dead.state,
        QueueState::Dead,
        "final nack is explicit dead-letter"
    );
    assert_eq!(dead.attempts, 2);
    assert_eq!(dead.owner, None);
    assert_eq!(queue.claim("worker-c", 105, lease(10)).expect("none"), None);
}
