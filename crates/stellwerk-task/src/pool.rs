//! E-04: bounded worker pool over E-03's durable queue.
//!
//! Exactly `worker_count` scoped threads exist. Each claims one leased job at a
//! time, so the in-flight bound is structural rather than a counter guess.
//! Cancellation is a cloneable cooperative token propagated into every handler;
//! `Drain` waits for all queued jobs, while cancellation releases in-flight
//! leases after the handler observes the token and leaves unclaimed jobs queued.

use std::any::Any;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use thiserror::Error;

use crate::queue::{FleetQueue, QueueError, QueueJob};

#[derive(Debug, Clone, Default)]
pub struct FleetCancel {
    cancelled: Arc<AtomicBool>,
}

impl FleetCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobOutcome {
    Completed,
    Cancelled,
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolReport {
    pub claimed: usize,
    pub max_in_flight: usize,
    pub outcomes: BTreeMap<String, JobOutcome>,
}

#[derive(Debug, Error)]
pub enum PoolError {
    #[error("worker_count must be at least one")]
    InvalidWorkers,
    #[error(transparent)]
    Queue(#[from] QueueError),
}

#[derive(Debug, Clone)]
pub struct FleetPool {
    queue: FleetQueue,
}

impl FleetPool {
    pub fn open(path: &Path) -> Result<Self, PoolError> {
        Ok(Self {
            queue: FleetQueue::open(path)?,
        })
    }

    /// Run at most `worker_count` jobs concurrently until the queue has no
    /// claimable work or `cancel` is observed. `Drain` is the normal shutdown:
    /// returning from this function means every claimed handler has joined.
    pub fn run_bounded<F>(
        &self,
        worker_count: usize,
        lease: Duration,
        now_unix: i64,
        cancel: &FleetCancel,
        handler: F,
    ) -> Result<PoolReport, PoolError>
    where
        F: Fn(&QueueJob, &FleetCancel) + Sync,
    {
        if worker_count == 0 {
            return Err(PoolError::InvalidWorkers);
        }
        let shared = Mutex::new(Shared {
            claimed: 0,
            active: 0,
            max_in_flight: 0,
            outcomes: BTreeMap::new(),
        });
        let first_error: Mutex<Option<QueueError>> = Mutex::new(None);

        std::thread::scope(|scope| {
            for index in 0..worker_count {
                let owner = format!("pool-{index}");
                let shared = &shared;
                let first_error = &first_error;
                let handler = &handler;
                let queue = &self.queue;
                scope.spawn(move || {
                    let worker = Worker {
                        queue,
                        owner: &owner,
                        lease,
                        now_unix,
                        cancel,
                        handler,
                        shared,
                    };
                    if let Err(error) = worker.run() {
                        let mut slot = first_error.lock().expect("error mutex");
                        if slot.is_none() {
                            *slot = Some(error);
                        }
                    }
                });
            }
        });

        if let Some(error) = first_error.into_inner().expect("error mutex") {
            return Err(PoolError::Queue(error));
        }
        let shared = shared.into_inner().expect("shared mutex");
        Ok(PoolReport {
            claimed: shared.claimed,
            max_in_flight: shared.max_in_flight,
            outcomes: shared.outcomes,
        })
    }
}

struct Shared {
    claimed: usize,
    active: usize,
    max_in_flight: usize,
    outcomes: BTreeMap<String, JobOutcome>,
}

struct Worker<'a, F> {
    queue: &'a FleetQueue,
    owner: &'a str,
    lease: Duration,
    now_unix: i64,
    cancel: &'a FleetCancel,
    handler: &'a F,
    shared: &'a Mutex<Shared>,
}

impl<F> Worker<'_, F>
where
    F: Fn(&QueueJob, &FleetCancel),
{
    fn run(&self) -> Result<(), QueueError> {
        while !self.cancel.is_cancelled() {
            let Some(job) = self.queue.claim(self.owner, self.now_unix, self.lease)? else {
                break;
            };
            self.record_claimed();
            let outcome = self.execute(&job);
            match outcome {
                Ok(outcome) => {
                    self.queue.ack(&job.id, self.owner, self.now_unix)?;
                    self.record_outcome(&job.id, outcome);
                }
                Err(message) => {
                    self.queue.nack(&job.id, self.owner, self.now_unix)?;
                    self.record_outcome(&job.id, JobOutcome::Failed { message });
                }
            }
        }
        Ok(())
    }

    fn execute(&self, job: &QueueJob) -> Result<JobOutcome, String> {
        let guard = ActiveGuard::enter(self.shared);
        let result = catch_unwind(AssertUnwindSafe(|| (self.handler)(job, self.cancel)));
        drop(guard);
        match result {
            Ok(()) if self.cancel.is_cancelled() => Ok(JobOutcome::Cancelled),
            Ok(()) => Ok(JobOutcome::Completed),
            Err(payload) => Err(panic_message(payload.as_ref())),
        }
    }

    fn record_claimed(&self) {
        let mut shared = self.shared.lock().expect("shared mutex");
        shared.claimed += 1;
    }

    fn record_outcome(&self, job_id: &str, outcome: JobOutcome) {
        let mut shared = self.shared.lock().expect("shared mutex");
        shared.outcomes.insert(job_id.to_owned(), outcome);
    }
}

struct ActiveGuard<'a> {
    shared: &'a Mutex<Shared>,
}

impl<'a> ActiveGuard<'a> {
    fn enter(shared: &'a Mutex<Shared>) -> Self {
        let mut state = shared.lock().expect("shared mutex");
        state.active += 1;
        state.max_in_flight = state.max_in_flight.max(state.active);
        drop(state);
        Self { shared }
    }
}

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.shared.lock().expect("shared mutex");
        state.active -= 1;
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "job handler panicked".to_owned()
    }
}
