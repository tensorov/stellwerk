//! E-04: bounded worker pool, cooperative cancellation, graceful drain, and
//! panic containment without lost leases.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use stellwerk_task::pool::{FleetCancel, FleetPool, JobOutcome};
use stellwerk_task::queue::{FleetQueue, QueueState};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "stellwerk-fleet-pool-{}-{tag}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create scratch");
        Self(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("pool.db")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn bounded_pool_runs_four_jobs_with_two_workers_without_exceeding_bound() {
    let scratch = Scratch::new("bound");
    let queue = FleetQueue::open(&scratch.db()).expect("queue");
    for index in 0..4 {
        queue
            .enqueue(&format!("job-{index}"), &format!("task-{index}"), "{}", 1)
            .expect("enqueue");
    }
    let pool = FleetPool::open(&scratch.db()).expect("pool");
    let active = AtomicUsize::new(0);
    let max_seen = AtomicUsize::new(0);
    let cancel = FleetCancel::new();
    let report = pool
        .run_bounded(2, Duration::from_secs(30), 100, &cancel, |_, _| {
            let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
            max_seen.fetch_max(now_active, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(15));
            active.fetch_sub(1, Ordering::SeqCst);
        })
        .expect("pool drains");
    assert_eq!(report.claimed, 4);
    assert_eq!(report.outcomes.len(), 4);
    assert!(report
        .outcomes
        .values()
        .all(|outcome| *outcome == JobOutcome::Completed));
    assert!(
        report.max_in_flight <= 2 && max_seen.load(Ordering::SeqCst) <= 2,
        "four jobs on two workers must never exceed two in flight"
    );
    assert!(report.max_in_flight >= 1);
    for index in 0..4 {
        let job = queue
            .get(&format!("job-{index}"))
            .expect("get")
            .expect("job");
        assert_eq!(job.state, QueueState::Acked);
        assert_eq!(job.owner, None);
    }
}

#[test]
fn graceful_shutdown_drains_queued_jobs_before_returning() {
    let scratch = Scratch::new("drain");
    let queue = FleetQueue::open(&scratch.db()).expect("queue");
    for index in 0..5 {
        queue
            .enqueue(&format!("job-{index}"), "task", "{}", 1)
            .expect("enqueue");
    }
    let pool = FleetPool::open(&scratch.db()).expect("pool");
    let finished = AtomicUsize::new(0);
    let report = pool
        .run_bounded(
            2,
            Duration::from_secs(30),
            100,
            &FleetCancel::new(),
            |_, _| {
                std::thread::sleep(Duration::from_millis(1));
                finished.fetch_add(1, Ordering::SeqCst);
            },
        )
        .expect("graceful drain");
    assert_eq!(report.claimed, 5);
    assert_eq!(finished.load(Ordering::SeqCst), 5);
    assert_eq!(report.outcomes.len(), 5);
}

#[test]
fn cancellation_propagates_to_in_flight_handler_and_releases_lease() {
    let scratch = Scratch::new("cancel");
    let queue = FleetQueue::open(&scratch.db()).expect("queue");
    queue
        .enqueue("job-1", "task-1", "{}", 1)
        .expect("enqueue 1");
    queue
        .enqueue("job-2", "task-2", "{}", 1)
        .expect("enqueue 2");
    let pool = FleetPool::open(&scratch.db()).expect("pool");
    let cancel = FleetCancel::new();
    let started = Arc::new(AtomicBool::new(false));
    let canceller = {
        let cancel = cancel.clone();
        let started = Arc::clone(&started);
        std::thread::spawn(move || {
            while !started.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            cancel.cancel();
        })
    };
    let report = pool
        .run_bounded(1, Duration::from_secs(30), 100, &cancel, |job, signal| {
            if job.id == "job-1" {
                started.store(true, Ordering::SeqCst);
                let deadline = Instant::now() + Duration::from_secs(2);
                while !signal.is_cancelled() && Instant::now() < deadline {
                    std::thread::yield_now();
                }
                assert!(
                    signal.is_cancelled(),
                    "cancel token reaches in-flight worker"
                );
            }
        })
        .expect("cancel run");
    canceller.join().expect("canceller joins");
    assert_eq!(report.claimed, 1, "cancelled pool stops claiming new work");
    assert_eq!(report.outcomes.get("job-1"), Some(&JobOutcome::Cancelled));
    let first = queue.get("job-1").expect("get").expect("job");
    assert_eq!(
        first.state,
        QueueState::Acked,
        "lease is released after cancellation"
    );
    assert_eq!(first.owner, None);
    let second = queue.get("job-2").expect("get").expect("job");
    assert_eq!(
        second.state,
        QueueState::Queued,
        "unclaimed work is not lost"
    );
}

#[test]
fn panicking_job_becomes_failed_and_lease_is_not_left_hanging() {
    let scratch = Scratch::new("panic");
    let queue = FleetQueue::open(&scratch.db()).expect("queue");
    queue
        .enqueue("panic-job", "task-1", "{}", 1)
        .expect("enqueue");
    queue.enqueue("ok-job", "task-2", "{}", 1).expect("enqueue");
    let pool = FleetPool::open(&scratch.db()).expect("pool");
    let report = pool
        .run_bounded(
            1,
            Duration::from_secs(30),
            100,
            &FleetCancel::new(),
            |job, _| {
                if job.id == "panic-job" {
                    panic!("boom");
                }
            },
        )
        .expect("panic contained");
    assert_eq!(report.claimed, 2);
    assert_eq!(
        report.outcomes.get("panic-job"),
        Some(&JobOutcome::Failed {
            message: "boom".to_owned()
        })
    );
    assert_eq!(report.outcomes.get("ok-job"), Some(&JobOutcome::Completed));
    let failed = queue.get("panic-job").expect("get").expect("job");
    assert_eq!(
        failed.state,
        QueueState::Dead,
        "one-attempt panic exhausts retries"
    );
    assert_eq!(failed.owner, None);
    assert_eq!(failed.lease_expires_at, None);
}
