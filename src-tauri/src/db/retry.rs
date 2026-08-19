//! Bounded retry for transient SQLite write-lock contention (Phase 15,
//! TEST_STRATEGY.md §5 "DB busy / IO failure").
//!
//! Every connection already sets `busy_timeout(5s)`, but that only covers waits
//! SQLite can absorb inside one call, and when it runs out it returns
//! `SQLITE_BUSY` like any other error. One such return is fatal to a scan: the
//! pipeline's drain loop treats a failed batch write as terminal and the scan
//! goes `Failed`, losing a multi-minute enumeration to a lock that cleared
//! milliseconds later.
//!
//! This is the one explicit layer above that: retry *only* lock contention, a
//! bounded number of times, with growing backoff, then give up with a detail
//! saying how hard we tried.
//!
//! Deliberately narrow. A primary-key violation, a schema mismatch or a full
//! disk is returned on the first attempt — retrying the first two is a spin and
//! retrying the third writes the same bytes to the same full disk.

use std::thread;
use std::time::{Duration, Instant};

use crate::error::{AppError, AppResult, DB_BUSY};

/// How hard to try before giving up. Total sleep is bounded by
/// [`RetryPolicy::max_total_backoff`], so a caller can reason about the worst
/// case without reading this module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Including the first try. Values below 1 are treated as 1.
    pub max_attempts: u32,
    pub initial_backoff: Duration,
    /// Backoff doubles each attempt but never exceeds this.
    pub max_backoff: Duration,
}

impl Default for RetryPolicy {
    /// 5 attempts, 20 ms → 250 ms: about a third of a second of patience, which
    /// is far below the 5 s `busy_timeout` each attempt may itself spend, and
    /// short enough that a genuinely stuck lock is reported while the user is
    /// still looking at the screen.
    fn default() -> Self {
        Self {
            max_attempts: 5,
            initial_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(250),
        }
    }
}

impl RetryPolicy {
    pub const fn new(max_attempts: u32, initial_backoff: Duration, max_backoff: Duration) -> Self {
        Self {
            max_attempts,
            initial_backoff,
            max_backoff,
        }
    }

    /// Upper bound on time spent asleep between attempts.
    pub fn max_total_backoff(&self) -> Duration {
        let mut total = Duration::ZERO;
        let mut backoff = self.initial_backoff;
        for _ in 1..self.max_attempts.max(1) {
            total += backoff;
            backoff = (backoff * 2).min(self.max_backoff);
        }
        total
    }
}

/// Transient write-lock contention, and nothing else. Keyed on the code rather
/// than `retryable`, which several unrelated errors also set (a disconnected
/// share, a scan-limit refusal) and which must not pull them into this loop.
pub fn is_lock_contention(err: &AppError) -> bool {
    err.code == DB_BUSY
}

/// Run `op`, retrying only while it fails with [`crate::error::DB_BUSY`].
///
/// `op` must be idempotent under a rolled-back transaction, which is what a
/// `SQLITE_BUSY` leaves behind: SQLite never half-applies a statement it
/// refused to start.
pub fn with_retry<T>(policy: RetryPolicy, op: impl FnMut() -> AppResult<T>) -> AppResult<T> {
    with_retry_using(policy, thread::sleep, op)
}

/// [`with_retry`] with the sleep injected, so tests can assert the backoff
/// schedule without spending it.
pub fn with_retry_using<T>(
    policy: RetryPolicy,
    mut sleep: impl FnMut(Duration),
    mut op: impl FnMut() -> AppResult<T>,
) -> AppResult<T> {
    let attempts = policy.max_attempts.max(1);
    let started = Instant::now();
    let mut backoff = policy.initial_backoff;
    let mut attempt: u32 = 1;
    loop {
        match op() {
            Ok(value) => return Ok(value),
            Err(err) if !is_lock_contention(&err) => return Err(err),
            Err(err) if attempt >= attempts => {
                return Err(gave_up(err, attempts, started.elapsed()))
            }
            Err(_) => {
                sleep(backoff);
                backoff = (backoff * 2).min(policy.max_backoff);
                attempt += 1;
            }
        }
    }
}

/// Keep the code (callers and the UI have one rule for "the database is busy")
/// but replace the detail so the log says this was not one unlucky moment.
fn gave_up(err: AppError, attempts: u32, waited: Duration) -> AppError {
    let original = err.details.unwrap_or_else(|| "no detail".to_string());
    AppError::db_busy(format!(
        "still locked after {attempts} attempts over {} ms: {original}",
        waited.as_millis()
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::mpsc;

    fn busy() -> AppError {
        AppError::db_busy("database is locked")
    }

    #[test]
    fn a_successful_operation_never_sleeps() {
        let slept: RefCell<Vec<Duration>> = RefCell::new(Vec::new());
        let mut calls = 0;
        let out = with_retry_using(
            RetryPolicy::default(),
            |d| slept.borrow_mut().push(d),
            || {
                calls += 1;
                Ok(7)
            },
        )
        .unwrap();
        assert_eq!(out, 7);
        assert_eq!(calls, 1);
        assert!(slept.borrow().is_empty());
    }

    #[test]
    fn a_lock_that_clears_is_retried_until_it_does() {
        let slept: RefCell<Vec<Duration>> = RefCell::new(Vec::new());
        let mut calls = 0;
        let out = with_retry_using(
            RetryPolicy::new(5, Duration::from_millis(10), Duration::from_millis(1_000)),
            |d| slept.borrow_mut().push(d),
            || {
                calls += 1;
                if calls < 3 {
                    Err(busy())
                } else {
                    Ok(calls)
                }
            },
        )
        .unwrap();
        assert_eq!(out, 3);
        assert_eq!(
            *slept.borrow(),
            vec![Duration::from_millis(10), Duration::from_millis(20)],
            "backoff doubles between attempts"
        );
    }

    #[test]
    fn backoff_is_capped() {
        let slept: RefCell<Vec<Duration>> = RefCell::new(Vec::new());
        let policy = RetryPolicy::new(6, Duration::from_millis(10), Duration::from_millis(25));
        let err = with_retry_using(
            policy,
            |d| slept.borrow_mut().push(d),
            || Err::<(), _>(busy()),
        )
        .unwrap_err();
        assert_eq!(
            *slept.borrow(),
            vec![
                Duration::from_millis(10),
                Duration::from_millis(20),
                Duration::from_millis(25),
                Duration::from_millis(25),
                Duration::from_millis(25),
            ]
        );
        assert_eq!(err.code, DB_BUSY);
        assert_eq!(
            policy.max_total_backoff(),
            Duration::from_millis(105),
            "the documented bound matches what is actually slept"
        );
    }

    /// The whole point of the narrow predicate: a constraint violation retried
    /// five times is five identical failures and a slower error message.
    #[test]
    fn nothing_but_lock_contention_is_retried() {
        for err in [
            AppError::database("SQLITE_FAILURE", "UNIQUE constraint failed"),
            AppError::disk_full("database or disk is full"),
            // Retryable, but not *this* kind of retryable.
            AppError::new(
                crate::error::ErrorCategory::Network,
                "TARGET_DISCONNECTED",
                "share went away",
            )
            .retryable(true),
        ] {
            let mut calls = 0;
            let code = err.code.clone();
            let out = with_retry_using(
                RetryPolicy::default(),
                |_| panic!("must not sleep for {code}"),
                || {
                    calls += 1;
                    Err::<(), _>(err.clone())
                },
            )
            .unwrap_err();
            assert_eq!(calls, 1, "{code} was retried");
            assert_eq!(out.code, code);
        }
    }

    #[test]
    fn giving_up_says_how_hard_it_tried() {
        let err = with_retry_using(
            RetryPolicy::new(3, Duration::from_micros(1), Duration::from_micros(1)),
            |_| {},
            || Err::<(), _>(busy()),
        )
        .unwrap_err();
        assert_eq!(err.code, DB_BUSY);
        assert!(err.retryable, "the caller may still retry the whole job");
        let details = err.details.unwrap_or_default();
        assert!(details.contains("3 attempts"), "{details}");
        assert!(details.contains("database is locked"), "{details}");
    }

    #[test]
    fn zero_attempts_still_runs_the_operation_once() {
        let mut calls = 0;
        let _ = with_retry_using(
            RetryPolicy::new(0, Duration::from_micros(1), Duration::from_micros(1)),
            |_| panic!("must not sleep"),
            || {
                calls += 1;
                Err::<(), _>(busy())
            },
        );
        assert_eq!(calls, 1);
    }

    // -----------------------------------------------------------------------
    // Real SQLite contention, not a hand-made AppError.
    // -----------------------------------------------------------------------

    /// Two connections to one file. `busy_timeout(0)` so the loser reports
    /// `SQLITE_BUSY` immediately instead of blocking for the production 5 s.
    fn open(path: &std::path::Path) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.busy_timeout(Duration::ZERO).unwrap();
        conn
    }

    #[test]
    fn a_real_write_lock_produces_the_retryable_code() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("busy.db");
        let holder = open(&path);
        holder.execute_batch("CREATE TABLE t(x)").unwrap();
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();

        let other = open(&path);
        let err = AppError::from(other.execute_batch("BEGIN IMMEDIATE").unwrap_err());
        assert_eq!(err.code, DB_BUSY, "{err:?}");
        assert!(err.retryable);
        assert!(is_lock_contention(&err));
    }

    #[test]
    fn a_real_lock_that_clears_mid_backoff_lets_the_write_through() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("busy.db");
        {
            let setup = open(&path);
            setup.execute_batch("CREATE TABLE t(x)").unwrap();
        }
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (held_tx, held_rx) = mpsc::channel::<()>();
        let holder = {
            let path = path.clone();
            std::thread::spawn(move || {
                let conn = open(&path);
                conn.execute_batch("BEGIN IMMEDIATE; INSERT INTO t VALUES (1)")
                    .unwrap();
                held_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                conn.execute_batch("COMMIT").unwrap();
            })
        };
        held_rx.recv().unwrap();

        let other = open(&path);
        let mut attempts = 0;
        let out = with_retry(
            RetryPolicy::new(40, Duration::from_millis(5), Duration::from_millis(20)),
            || {
                attempts += 1;
                if attempts == 2 {
                    // Let the holder go while we are inside the retry loop, so
                    // the success is a genuine recovery and not a race we lost.
                    release_tx.send(()).unwrap();
                }
                other
                    .execute_batch("BEGIN IMMEDIATE; INSERT INTO t VALUES (2); COMMIT")
                    .map_err(AppError::from)
            },
        );
        holder.join().unwrap();
        out.expect("the write succeeded once the lock cleared");
        assert!(attempts >= 2, "the first attempt really was blocked");
        let rows: i64 = other
            .query_row("SELECT count(*) FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2);
    }

    #[test]
    fn a_lock_that_never_clears_gives_up_instead_of_hanging() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("busy.db");
        let holder = open(&path);
        holder
            .execute_batch("CREATE TABLE t(x); BEGIN IMMEDIATE; INSERT INTO t VALUES (1)")
            .unwrap();

        let other = open(&path);
        let policy = RetryPolicy::new(4, Duration::from_millis(2), Duration::from_millis(8));
        let started = Instant::now();
        let err = with_retry(policy, || {
            other
                .execute_batch("BEGIN IMMEDIATE; INSERT INTO t VALUES (2); COMMIT")
                .map_err(AppError::from)
        })
        .unwrap_err();
        assert_eq!(err.code, DB_BUSY);
        assert!(
            err.details.unwrap_or_default().contains("4 attempts"),
            "the give-up is explicit, not a silent last failure"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "bounded: it must not sit on the production busy_timeout"
        );
    }
}
