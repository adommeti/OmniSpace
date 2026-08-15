//! Global worker budget: a cancellation-aware counting semaphore shared by all
//! scans (ARCHITECTURE.md §7 "global semaphore for total expensive work").
//!
//! Implemented with `Mutex` + `Condvar` so it works on plain threads (the
//! pipeline is thread-based) and needs no async runtime in tests.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use crate::domain::CancellationToken;

/// How often a waiter re-checks its cancellation token.
const WAIT_SLICE: Duration = Duration::from_millis(25);

#[derive(Debug)]
struct Inner {
    capacity: usize,
    available: Mutex<usize>,
    changed: Condvar,
}

/// Shared budget handle. Cheap to clone.
#[derive(Debug, Clone)]
pub struct WorkerBudget(Arc<Inner>);

/// RAII permits; returned to the budget on drop.
#[derive(Debug)]
pub struct Permit {
    budget: WorkerBudget,
    count: usize,
}

impl Permit {
    pub fn count(&self) -> usize {
        self.count
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.budget.release(self.count);
    }
}

/// Outcome of a blocking acquire.
#[derive(Debug, PartialEq, Eq)]
pub enum AcquireError {
    /// The token was cancelled while waiting.
    Cancelled,
}

impl WorkerBudget {
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self(Arc::new(Inner {
            capacity,
            available: Mutex::new(capacity),
            changed: Condvar::new(),
        }))
    }

    pub fn capacity(&self) -> usize {
        self.0.capacity
    }

    pub fn available(&self) -> usize {
        *self
            .0
            .available
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Non-blocking acquire of `count` permits (clamped to capacity).
    pub fn try_acquire(&self, count: usize) -> Option<Permit> {
        let count = count.clamp(1, self.0.capacity);
        let mut available = self
            .0
            .available
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *available >= count {
            *available -= count;
            Some(Permit {
                budget: self.clone(),
                count,
            })
        } else {
            None
        }
    }

    /// Block until `count` permits are free or `cancellation` fires. Requests
    /// larger than the capacity are clamped so a scan can never wait forever
    /// on an impossible amount.
    pub fn acquire(
        &self,
        count: usize,
        cancellation: &CancellationToken,
    ) -> Result<Permit, AcquireError> {
        let count = count.clamp(1, self.0.capacity);
        let mut available = self
            .0
            .available
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        loop {
            if cancellation.is_cancelled() {
                return Err(AcquireError::Cancelled);
            }
            if *available >= count {
                *available -= count;
                return Ok(Permit {
                    budget: self.clone(),
                    count,
                });
            }
            let (guard, _timeout) = self
                .0
                .changed
                .wait_timeout(available, WAIT_SLICE)
                .unwrap_or_else(PoisonError::into_inner);
            available = guard;
        }
    }

    fn release(&self, count: usize) {
        let mut available = self
            .0
            .available
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *available = (*available + count).min(self.0.capacity);
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn permits_are_returned_on_drop_and_requests_are_clamped() {
        let budget = WorkerBudget::new(4);
        let p = budget.try_acquire(3).unwrap();
        assert_eq!(budget.available(), 1);
        assert!(budget.try_acquire(2).is_none());
        drop(p);
        assert_eq!(budget.available(), 4);
        let big = budget.acquire(999, &CancellationToken::new()).unwrap();
        assert_eq!(big.count(), 4);
        assert_eq!(budget.available(), 0);
    }

    #[test]
    fn blocked_acquire_wakes_when_permits_return() {
        let budget = WorkerBudget::new(2);
        let held = budget.try_acquire(2).unwrap();
        let waiter = {
            let budget = budget.clone();
            thread::spawn(move || {
                budget
                    .acquire(1, &CancellationToken::new())
                    .map(|p| p.count())
            })
        };
        thread::sleep(Duration::from_millis(60));
        drop(held);
        assert_eq!(waiter.join().unwrap(), Ok(1));
    }

    #[test]
    fn blocked_acquire_observes_cancellation() {
        let budget = WorkerBudget::new(1);
        let _held = budget.try_acquire(1).unwrap();
        let token = CancellationToken::new();
        let waiter = {
            let (budget, token) = (budget.clone(), token.clone());
            thread::spawn(move || budget.acquire(1, &token).map(|_| ()))
        };
        thread::sleep(Duration::from_millis(40));
        token.cancel();
        assert_eq!(waiter.join().unwrap(), Err(AcquireError::Cancelled));
        assert_eq!(budget.available(), 0, "held permit still outstanding");
    }
}
