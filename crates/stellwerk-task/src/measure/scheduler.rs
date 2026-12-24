//! Bounded parallel execution for measurement episodes.
//!
//! Production measurement uses exactly four lanes (`PARALLELISM`) behind a
//! counting semaphore. Waiting episodes are ordered FIFO inside each arm
//! priority, with lower arm priority values drained first.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

use thiserror::Error;

pub const PRIORITY_LEVELS: usize = 3;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum SchedulerError {
    #[error("scheduler requires at least one lane")]
    NoLanes,
    #[error("scheduler priority {0} is outside 0..{PRIORITY_LEVELS}")]
    InvalidPriority(usize),
    #[error("scheduler job index {index} is out of range for {len} jobs")]
    IndexOutOfBounds { index: usize, len: usize },
    #[error("scheduler job index {0} is duplicated")]
    DuplicateIndex(usize),
    #[error("scheduler job index {0} produced no result")]
    MissingResult(usize),
}

/// Counting semaphore with RAII permits.
#[derive(Debug)]
pub struct Semaphore {
    permits: Mutex<usize>,
    available: Condvar,
}

impl Semaphore {
    pub fn new(permits: usize) -> Self {
        Self {
            permits: Mutex::new(permits),
            available: Condvar::new(),
        }
    }

    pub fn acquire(&self) -> SemaphorePermit<'_> {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *permits == 0 {
            permits = self
                .available
                .wait(permits)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *permits -= 1;
        SemaphorePermit(self)
    }
}

pub struct SemaphorePermit<'a>(&'a Semaphore);

impl Drop for SemaphorePermit<'_> {
    fn drop(&mut self) {
        let mut permits = self
            .0
            .permits
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *permits += 1;
        self.0.available.notify_one();
    }
}

/// FIFO queue per priority level; lower values have higher priority.
#[derive(Debug)]
pub struct PriorityFifo<T> {
    queues: [VecDeque<T>; PRIORITY_LEVELS],
}

impl<T> Default for PriorityFifo<T> {
    fn default() -> Self {
        Self {
            queues: std::array::from_fn(|_| VecDeque::new()),
        }
    }
}

impl<T> PriorityFifo<T> {
    pub fn push(&mut self, priority: usize, value: T) -> Result<(), SchedulerError> {
        let queue = self
            .queues
            .get_mut(priority)
            .ok_or(SchedulerError::InvalidPriority(priority))?;
        queue.push_back(value);
        Ok(())
    }

    pub fn pop(&mut self) -> Option<T> {
        self.queues.iter_mut().find_map(VecDeque::pop_front)
    }
}

pub struct Job<T> {
    pub index: usize,
    pub priority: usize,
    pub task: T,
}

/// Execute `jobs` on `lanes` worker threads. Each running job holds one
/// semaphore permit. Results are returned in index order regardless of queue
/// priority or completion order.
pub fn run_prioritized<J, R>(jobs: Vec<Job<J>>, lanes: usize) -> Result<Vec<R>, SchedulerError>
where
    J: FnOnce() -> R + Send,
    R: Send,
{
    if lanes == 0 {
        return Err(SchedulerError::NoLanes);
    }
    let len = jobs.len();
    if len == 0 {
        return Ok(Vec::new());
    }
    let mut queue = PriorityFifo::default();
    let mut seen = vec![false; len];
    let mut slots = Vec::with_capacity(len);
    for job in jobs {
        let index = job.index;
        if index >= len {
            return Err(SchedulerError::IndexOutOfBounds { index, len });
        }
        if seen[index] {
            return Err(SchedulerError::DuplicateIndex(index));
        }
        seen[index] = true;
        queue.push(job.priority, (index, job.task))?;
        slots.push(None);
    }

    let queue = Mutex::new(queue);
    let results = Mutex::new(slots);
    let semaphore = Semaphore::new(lanes);
    std::thread::scope(|scope| {
        for _ in 0..lanes {
            scope.spawn(|| loop {
                let _permit = semaphore.acquire();
                let next = {
                    let mut queue = queue
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    queue.pop()
                };
                let Some((index, task)) = next else {
                    break;
                };
                let result = task();
                let mut results = results
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                results[index] = Some(result);
            });
        }
    });

    let mut slots = results
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    (0..len)
        .map(|index| {
            slots[index]
                .take()
                .ok_or(SchedulerError::MissingResult(index))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn semaphore_never_allows_more_than_four_active_lanes() {
        let semaphore = Arc::new(Semaphore::new(4));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        std::thread::scope(|scope| {
            for _ in 0..12 {
                let semaphore = Arc::clone(&semaphore);
                let active = Arc::clone(&active);
                let peak = Arc::clone(&peak);
                scope.spawn(move || {
                    let _permit = semaphore.acquire();
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(15));
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(peak.load(Ordering::SeqCst), 4);
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn priority_queue_is_fifo_within_each_arm_priority() {
        let mut queue = PriorityFifo::default();
        queue.push(2, "c1").expect("push");
        queue.push(0, "a1").expect("push");
        queue.push(1, "b1").expect("push");
        queue.push(0, "a2").expect("push");
        queue.push(2, "c2").expect("push");
        let drained: Vec<&str> = std::iter::from_fn(|| queue.pop()).collect();
        assert_eq!(drained, vec!["a1", "a2", "b1", "c1", "c2"]);
        assert_eq!(
            queue.push(3, "invalid"),
            Err(SchedulerError::InvalidPriority(3))
        );
    }

    #[test]
    fn bounded_scheduler_uses_four_lanes_and_preserves_result_slots() {
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let jobs: Vec<Job<_>> = (0..12)
            .map(|index| {
                let active = Arc::clone(&active);
                let peak = Arc::clone(&peak);
                Job {
                    index,
                    priority: index % PRIORITY_LEVELS,
                    task: move || {
                        let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                        peak.fetch_max(now, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(15));
                        active.fetch_sub(1, Ordering::SeqCst);
                        index * 2
                    },
                }
            })
            .collect();
        let results = run_prioritized(jobs, 4).expect("run");
        assert_eq!(results, (0..12).map(|index| index * 2).collect::<Vec<_>>());
        assert_eq!(peak.load(Ordering::SeqCst), 4);
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn bounded_scheduler_orders_jobs_by_priority_on_one_lane() {
        let order = Arc::new(Mutex::new(Vec::new()));
        let jobs: Vec<Job<_>> = [(2, "C"), (0, "A"), (1, "B"), (0, "A")]
            .into_iter()
            .enumerate()
            .map(|(index, (priority, label))| {
                let order = Arc::clone(&order);
                Job {
                    index,
                    priority,
                    task: move || {
                        order.lock().expect("order").push((index, label));
                    },
                }
            })
            .collect();
        run_prioritized(jobs, 1).expect("run");
        let order = order.lock().expect("order").clone();
        assert_eq!(order, vec![(1, "A"), (3, "A"), (2, "B"), (0, "C")]);
    }
}
