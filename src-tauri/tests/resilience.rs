//! Failure-mode integration tests (Phase 15 item 5, TEST_STRATEGY.md §5).
//!
//! §5 of TEST_STRATEGY.md is the performance/robustness acceptance set — its
//! numbered measurements are covered by the benchmark jobs; this file covers
//! the other half of the same section, the behaviour under duress that must
//! hold no matter how slow the machine is: cancel under load, database lock
//! contention, an SMB share that disappears *while* a scan is producing, and
//! a full disk.
//!
//! Restart-with-incomplete-scans lives in `tests/scan_recovery.rs`, next to the
//! rest of the recovery suite.
//!
//! Everything drives real `ScanManager` sessions against real SQLite databases
//! in a `tempfile::tempdir()`. Where a condition cannot be produced honestly on
//! a developer machine (a genuinely full volume), the test says so in a comment
//! and asserts only the part that *is* provable.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use omnispace_lib::db::retry::{with_retry, RetryPolicy};
use omnispace_lib::db::{AppDirs, CatalogDb, NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    CancellationToken, ExtensionStat, FileRecord, NodeId, ObjectType, OwnerStat, ScanControl,
    ScanErrorRecord, ScanId, ScanOptions, ScanPhase, ScanProfile, ScanState, ScanTarget,
    TargetKind,
};
use omnispace_lib::error::{DB_BUSY, DISK_FULL};
use omnispace_lib::fixtures::FixtureSpec;
use omnispace_lib::import_export::api::{ReportDataset, ReportScope, SizeMode};
use omnispace_lib::import_export::export_scan;
use omnispace_lib::import_export::report::export_csv;
use omnispace_lib::query::{
    AgeBreakdown, AgeBreakdownRequest, Breakdown, NodeEntry, NodeFilter, OwnerBreakdownRequest,
    Page, PageRequest, QueryService, ScanErrorEntry, ScopeSummary, SearchRequest, SearchResult,
    SortSpec, SqliteQueryService,
};
use omnispace_lib::scan::mock::RecordFault;
use omnispace_lib::scan::pipeline::{
    run_pipeline, PipelineConfig, PipelineRun, PipelineWriter, ProgressCell,
};
use omnispace_lib::scan::{
    CollectingEvents, MockScanner, ScanEventKind, ScanEventSink, ScanManager, ScanResourceConfig,
    ScanSummary, Scanner, StartScan,
};
use omnispace_lib::{AppError, AppResult, ErrorCategory};

/// Only ever hit by a deadlock. Sized for the slowest observed environment
/// (the Windows CI runner builds every test binary at once).
const WAIT: Duration = Duration::from_secs(180);

/// Budget for `wait_for` polling loops.
const SETTLE: Duration = Duration::from_millis(5_000);

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

struct Harness {
    _tmp: TempDir,
    dirs: AppDirs,
    manager: Arc<ScanManager>,
    catalog: Arc<Mutex<CatalogDb>>,
    events: Arc<CollectingEvents>,
}

fn harness(config: ScanResourceConfig) -> Harness {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
    dirs.ensure().unwrap();
    let catalog = Arc::new(Mutex::new(CatalogDb::open(dirs.catalog_db()).unwrap()));
    let events = Arc::new(CollectingEvents::default());
    let manager = Arc::new(ScanManager::new(
        config,
        dirs.clone(),
        Arc::clone(&catalog),
        Arc::clone(&events) as Arc<dyn ScanEventSink>,
    ));
    Harness {
        _tmp: tmp,
        dirs,
        manager,
        catalog,
        events,
    }
}

/// One slot, one worker: every scan after the first is forced to sit in
/// `Queued` inside `ScanGovernor::grant`, which is where cancellation under
/// saturation has to work.
fn one_slot_config() -> ScanResourceConfig {
    ScanResourceConfig {
        max_concurrent_scans: 1,
        global_worker_budget: 1,
        max_workers_per_scan: 1,
        batch_size: 100,
        queue_capacity_batches: 2,
        progress_interval_ms: 50,
        heartbeat_interval_ms: 1_000,
        ..ScanResourceConfig::default()
    }
}

fn network_config(streak_limit: u64) -> ScanResourceConfig {
    ScanResourceConfig {
        max_concurrent_scans: 2,
        global_worker_budget: 2,
        max_workers_per_scan: 1,
        network_worker_budget: 2,
        max_workers_per_network_scan: 1,
        batch_size: 100,
        queue_capacity_batches: 2,
        progress_interval_ms: 50,
        heartbeat_interval_ms: 1_000,
        network_error_streak_limit: streak_limit,
        ..ScanResourceConfig::default()
    }
}

fn target(display_path: &str, kind: TargetKind) -> ScanTarget {
    ScanTarget {
        internal_path: format!("\\\\?\\{display_path}"),
        display_path: display_path.into(),
        target_kind: kind,
        scan_profile: ScanProfile::Standard,
    }
}

fn start(
    h: &Harness,
    display_name: &str,
    target: ScanTarget,
    scanner: Arc<dyn Scanner>,
) -> ScanSummary {
    h.manager
        .start_scan(StartScan {
            target,
            options: ScanOptions::default(),
            display_name: display_name.into(),
            scanner,
        })
        .unwrap()
}

fn wait_for(mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + SETTLE;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        sleep(Duration::from_millis(5));
    }
    false
}

/// Long enough that a cancellation always lands mid-flight: 200 000 objects
/// paced at 1 ms per 100-record batch is at least two seconds of pure sleep.
fn long_running() -> Arc<dyn Scanner> {
    Arc::new(
        MockScanner::generated(FixtureSpec {
            files: 200_000,
            ..FixtureSpec::tiny(9)
        })
        .with_batch_delay(Duration::from_millis(1)),
    )
}

fn records(n: i64, root: &str) -> Vec<FileRecord> {
    (1..=n)
        .map(|id| FileRecord {
            node_id: NodeId(id),
            parent_id: (id != 1).then_some(NodeId(1)),
            depth: u32::from(id != 1),
            name: format!("n{id}"),
            display_path: format!("{root}\\n{id}"),
            object_type: if id == 1 {
                ObjectType::Directory
            } else {
                ObjectType::File
            },
            logical_size: 1_024,
            allocated_size: Some(4_096),
            created_at: Some(1_700_000_000_000),
            modified_at: Some(1_700_000_000_000),
            attributes: None,
            reparse_tag: None,
            owner_sid: None,
            file_identity: None,
            hard_link_count: None,
        })
        .collect()
}

/// `ERROR_NETNAME_DELETED`: how a share that goes away announces itself
/// against every remaining path.
fn netname_deleted(i: usize) -> ScanErrorRecord {
    ScanErrorRecord {
        node_id: None,
        path: format!("\\\\fs01\\share\\d{i}"),
        phase: "enumerate".into(),
        os_code: Some(64),
        message: "The specified network name is no longer available".into(),
    }
}

fn access_denied(i: usize) -> ScanErrorRecord {
    ScanErrorRecord {
        node_id: None,
        path: format!("\\\\fs01\\share\\locked{i}"),
        phase: "enumerate".into(),
        os_code: Some(5),
        message: "Access is denied".into(),
    }
}

fn node_count(dirs: &AppDirs, scan_id: &ScanId) -> i64 {
    let db = ScanDb::open_read_only(dirs.scan_db(scan_id).unwrap()).unwrap();
    let n = db
        .connection()
        .query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))
        .unwrap();
    n
}

fn state_events(h: &Harness, scan_id: &ScanId) -> Vec<ScanState> {
    h.events
        .for_scan(scan_id)
        .into_iter()
        .filter(|e| e.kind == ScanEventKind::State)
        .map(|e| e.scan.state)
        .collect()
}

// ---------------------------------------------------------------------------
// 1. Cancel under load
// ---------------------------------------------------------------------------

/// The gap the existing suite leaves: `scan_pipeline.rs` and
/// `scan_governance.rs` both cancel *running* scans and assert the outcome, but
/// neither measures how long the manager takes to answer, and neither cancels a
/// scan that is parked inside `ScanGovernor::grant` waiting for a slot that
/// will not free up. A cancel that queued behind the writer loop — or one that
/// a queued scan only noticed once it was finally admitted — would still pass
/// every test in this repo.
#[test]
fn cancel_is_answered_without_waiting_for_the_saturated_governor() {
    let h = harness(one_slot_config());
    let running = start(
        &h,
        "holds the only slot",
        target("D:\\Data", TargetKind::LocalFolder),
        long_running(),
    )
    .scan_id;
    let queued_a = start(
        &h,
        "queued a",
        target("D:\\More", TargetKind::LocalFolder),
        long_running(),
    )
    .scan_id;
    let queued_b = start(
        &h,
        "queued b",
        target("D:\\Even more", TargetKind::LocalFolder),
        long_running(),
    )
    .scan_id;

    assert!(
        wait_for(|| h.manager.snapshot(&running).unwrap().state == ScanState::Running),
        "the first scan must take the only slot"
    );
    for id in [&queued_a, &queued_b] {
        assert_eq!(
            h.manager.snapshot(id).unwrap().state,
            ScanState::Queued,
            "with one slot the other scans cannot be running"
        );
    }

    // (a) The call itself must not block. It only touches the session registry
    // and the event sink; if it ever waited on the pipeline this would sit
    // behind two seconds of paced batches.
    let ack = Instant::now();
    assert_eq!(
        h.manager.cancel(&queued_a).unwrap(),
        ScanState::Cancelling,
        "cancel is acknowledged for a queued scan too"
    );
    assert_eq!(h.manager.cancel(&queued_b).unwrap(), ScanState::Cancelling);
    let acked = ack.elapsed();
    assert!(
        acked < Duration::from_secs(1),
        "cancelling two queued scans took {acked:?}; the manager is blocking on \
         something it should not touch"
    );

    // (b) Both must actually finish while the slot they were waiting for is
    // still occupied. This is the assertion that fails if a queued scan only
    // observes cancellation after being admitted.
    let drained = Instant::now();
    assert_eq!(h.manager.wait(&queued_a, WAIT), Some(ScanState::Cancelled));
    assert_eq!(h.manager.wait(&queued_b, WAIT), Some(ScanState::Cancelled));
    let drain = drained.elapsed();
    assert!(
        !h.manager.snapshot(&running).unwrap().state.is_terminal(),
        "the queued scans must be cancelled while the slot is still held, not \
         after the running scan released it"
    );
    // Deliberately loose: TEST_STRATEGY.md §5 forbids brittle absolute speed
    // assertions on shared CI. This only has to be shorter than the ~2 s of
    // paced batches the holder still owes.
    assert!(
        drain < Duration::from_secs(30),
        "queued scans took {drain:?} to reach a terminal state"
    );

    // A cancelled queued scan still leaves an inspectable, finalized database.
    for id in [&queued_a, &queued_b] {
        let meta = ScanDb::open_read_only(h.dirs.scan_db(id).unwrap())
            .unwrap()
            .metadata()
            .unwrap();
        assert_eq!(meta.state, ScanState::Cancelled, "{id}");
        assert!(meta.aggregates_ready, "{id} was finalized");
        assert_eq!(node_count(&h.dirs, id), 0, "{id} never enumerated anything");
    }

    h.manager.cancel(&running).unwrap();
    assert_eq!(h.manager.wait(&running, WAIT), Some(ScanState::Cancelled));
    assert_eq!(h.manager.active_count(), 0);
    let workers = h.manager.governor().snapshot().metadata_workers;
    assert_eq!(
        workers.available, workers.capacity,
        "every permit went back to the global budget"
    );
}

/// `Cancelling` is not a bookkeeping detail — it is what the UI renders while
/// the scanner walks to its next batch boundary. For a scan that never ran, the
/// event sink must still see it, and it must carry live progress (a
/// non-terminal summary does; a terminal one deliberately does not).
#[test]
fn cancelling_is_published_to_the_event_sink_before_the_terminal_state() {
    let h = harness(one_slot_config());
    let running = start(
        &h,
        "holds the only slot",
        target("D:\\Data", TargetKind::LocalFolder),
        long_running(),
    )
    .scan_id;
    let queued = start(
        &h,
        "queued",
        target("D:\\More", TargetKind::LocalFolder),
        long_running(),
    )
    .scan_id;
    assert!(wait_for(
        || h.manager.snapshot(&running).unwrap().state == ScanState::Running
    ));
    assert_eq!(
        h.manager.snapshot(&queued).unwrap().state,
        ScanState::Queued
    );

    h.manager.cancel(&queued).unwrap();
    assert_eq!(h.manager.wait(&queued, WAIT), Some(ScanState::Cancelled));

    let states = state_events(&h, &queued);
    let cancelling = states
        .iter()
        .position(|s| *s == ScanState::Cancelling)
        .unwrap_or_else(|| panic!("no Cancelling state event was emitted: {states:?}"));
    let cancelled = states
        .iter()
        .position(|s| *s == ScanState::Cancelled)
        .unwrap_or_else(|| panic!("no Cancelled state event was emitted: {states:?}"));
    assert!(
        cancelling < cancelled,
        "Cancelling must precede Cancelled, got {states:?}"
    );
    assert!(
        !states.contains(&ScanState::Running),
        "this scan never got a slot, so it must never have looked like it ran: {states:?}"
    );

    let events = h.events.for_scan(&queued);
    let cancelling_event = events
        .iter()
        .find(|e| e.kind == ScanEventKind::State && e.scan.state == ScanState::Cancelling)
        .unwrap();
    assert!(
        cancelling_event.scan.progress.is_some(),
        "a Cancelling summary is still live and must carry progress the UI can show"
    );
    let cancelled_event = events
        .iter()
        .rfind(|e| e.kind == ScanEventKind::State && e.scan.state == ScanState::Cancelled)
        .unwrap();
    assert!(
        cancelled_event.scan.progress.is_none(),
        "a terminal summary reports final counters, not live progress"
    );
    assert!(cancelled_event.scan.completed_at.is_some());

    h.manager.cancel_all();
    assert_eq!(h.manager.wait(&running, WAIT), Some(ScanState::Cancelled));
}

// ---------------------------------------------------------------------------
// 2. Database busy / lock contention
// ---------------------------------------------------------------------------

fn storage() -> (TempDir, AppDirs) {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
    dirs.ensure().unwrap();
    (tmp, dirs)
}

fn new_scan(scan_id: &ScanId) -> NewScan {
    NewScan {
        scan_id: scan_id.clone(),
        root_display_path: "D:\\Data".into(),
        root_internal_path: "\\\\?\\D:\\Data".into(),
        target_kind: TargetKind::LocalFolder,
        profile: ScanProfile::Standard,
        started_at: 1_000,
        filesystem_type: Some("NTFS".into()),
        volume_identity: None,
    }
}

/// Two writable handles on one scan database, both with `busy_timeout` turned
/// off so the loser reports contention immediately instead of absorbing it for
/// the production five seconds. Opening happens before any transaction: a
/// migration check needs the lock too.
fn contending_pair(dirs: &AppDirs, scan_id: &ScanId) -> (ScanDb, ScanDb) {
    let path = dirs.scan_db(scan_id).unwrap();
    drop(ScanDb::create(&path, &new_scan(scan_id)).unwrap());
    let holder = ScanDb::open(&path).unwrap();
    let other = ScanDb::open(&path).unwrap();
    holder.connection().busy_timeout(Duration::ZERO).unwrap();
    other.connection().busy_timeout(Duration::ZERO).unwrap();
    (holder, other)
}

#[test]
fn real_write_lock_contention_is_reported_as_busy_and_retryable() {
    let (_tmp, dirs) = storage();
    let (holder, other) = contending_pair(&dirs, &ScanId::new("scan-busy"));
    holder
        .connection()
        .execute_batch("BEGIN IMMEDIATE")
        .unwrap();

    let err = AppError::from(
        other
            .connection()
            .execute_batch("BEGIN IMMEDIATE")
            .unwrap_err(),
    );
    assert_eq!(
        err.code, DB_BUSY,
        "a transient lock must not look like a schema violation: {err:?}"
    );
    assert_eq!(err.category, ErrorCategory::Database);
    assert!(
        err.retryable,
        "the whole point of the code is that the caller may try again"
    );
}

#[test]
fn the_retry_helper_gives_up_on_a_stuck_lock_and_succeeds_once_it_clears() {
    let (_tmp, dirs) = storage();
    let (holder, other) = contending_pair(&dirs, &ScanId::new("scan-retry"));
    holder
        .connection()
        .execute_batch("BEGIN IMMEDIATE; DELETE FROM scan_errors")
        .unwrap();

    let write = |db: &ScanDb| {
        db.connection()
            .execute_batch("BEGIN IMMEDIATE; DELETE FROM scan_errors; COMMIT")
            .map_err(AppError::from)
    };

    // Bounded: it must give up, not sit on the lock forever.
    let policy = RetryPolicy::new(4, Duration::from_millis(2), Duration::from_millis(8));
    let started = Instant::now();
    let err = with_retry(policy, || write(&other)).unwrap_err();
    assert_eq!(err.code, DB_BUSY);
    assert!(
        err.details.unwrap_or_default().contains("4 attempts"),
        "giving up must be explicit, not a silent last failure"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the helper must not fall back onto the production busy_timeout"
    );

    // The same call succeeds the moment the lock clears — no reconnect, no
    // reset, nothing to unwind: SQLite never half-applied the refused write.
    holder.connection().execute_batch("COMMIT").unwrap();
    with_retry(policy, || write(&other)).expect("the write went through once the lock cleared");
}

/// A primary-key violation retried five times is five identical failures and a
/// slower error message. The narrow predicate is what keeps that from
/// happening, so assert it against a real SQLite constraint rather than a
/// hand-made `AppError`.
#[test]
fn a_constraint_violation_is_never_retried() {
    let (_tmp, dirs) = storage();
    let scan_id = ScanId::new("scan-constraint");
    let db = ScanDb::create(dirs.scan_db(&scan_id).unwrap(), &new_scan(&scan_id)).unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    let batch = records(4, "D:\\Data");
    writer.write_records(&batch).unwrap();

    let mut attempts = 0;
    let started = Instant::now();
    let err = with_retry(RetryPolicy::default(), || {
        attempts += 1;
        // The same node ids again: a `nodes` primary-key violation.
        writer.write_records(&batch)
    })
    .unwrap_err();
    assert_eq!(attempts, 1, "a constraint violation must fail on the spot");
    assert_eq!(err.code, "SQLITE_FAILURE");
    assert!(!err.retryable);
    assert!(
        started.elapsed() < RetryPolicy::default().max_total_backoff(),
        "no backoff was spent"
    );
}

// ---------------------------------------------------------------------------
// 3. SMB disconnect mid-scan
// ---------------------------------------------------------------------------

/// The behaviour that mattered and had never been exercised. Every existing
/// disconnect test appends its `ERROR_NETNAME_DELETED` burst *after* the whole
/// record stream, because that is all `MockScanner` could do, so the watchdog
/// always tripped once enumeration had already finished — it had nothing left
/// to stop. With `RecordFault` the burst lands between batches, and the
/// assertion that the producer was truncated becomes meaningful.
#[test]
fn a_share_that_disappears_mid_scan_truncates_the_producer_and_keeps_what_committed() {
    let h = harness(network_config(8));
    const TOTAL: i64 = 20_000;
    let scanner = Arc::new(
        MockScanner::new(records(TOTAL, "\\\\fs01\\share"), Vec::new())
            .with_faults(vec![RecordFault::new(500, 40, netname_deleted(0))])
            .with_batch_delay(Duration::from_millis(1)),
    );
    let scan_id = start(
        &h,
        "share",
        target("\\\\fs01\\share", TargetKind::UncPath),
        scanner,
    )
    .scan_id;

    assert_eq!(
        h.manager.wait(&scan_id, WAIT),
        Some(ScanState::CompletedWithErrors),
        "partial results are kept and clearly labelled, never thrown away"
    );

    let snapshot = h.manager.snapshot(&scan_id).unwrap();
    let failure = snapshot.failure.as_ref().expect("a recorded failure");
    assert_eq!(failure.code, "TARGET_DISCONNECTED");
    assert_eq!(failure.category, ErrorCategory::Network);
    assert!(
        failure.retryable,
        "reconnecting and scanning again is the remediation"
    );
    assert!(snapshot.metrics.network_error_streak >= 8);

    let rows = node_count(&h.dirs, &scan_id);
    assert!(
        rows >= 500,
        "everything committed before the share went away must survive, got {rows}"
    );
    assert!(
        rows < TOTAL,
        "the watchdog must stop a live producer, but it ran to completion ({rows} rows)"
    );

    let meta = ScanDb::open_read_only(h.dirs.scan_db(&scan_id).unwrap())
        .unwrap()
        .metadata()
        .unwrap();
    assert_eq!(meta.state, ScanState::CompletedWithErrors);
    assert!(meta.aggregates_ready, "the partial scan stays queryable");

    let row = h
        .catalog
        .lock()
        .unwrap()
        .get_scan(&scan_id)
        .unwrap()
        .expect("catalog row");
    assert_eq!(row.state, ScanState::CompletedWithErrors);
    assert_eq!(
        row.failure.as_ref().map(|f| f.code.as_str()),
        Some("TARGET_DISCONNECTED")
    );
}

/// The other side of the same branch: with nothing committed there is no
/// partial scan worth keeping, so it is a plain failure rather than a
/// "completed with errors" that would show up in the scan list as usable.
#[test]
fn a_share_lost_before_anything_committed_fails_instead_of_pretending() {
    let h = harness(network_config(8));
    let scanner = Arc::new(MockScanner::new(
        Vec::new(),
        (0..40).map(netname_deleted).collect(),
    ));
    let scan_id = start(
        &h,
        "share",
        target("\\\\fs01\\share", TargetKind::UncPath),
        scanner,
    )
    .scan_id;

    assert_eq!(h.manager.wait(&scan_id, WAIT), Some(ScanState::Failed));
    let failure = h
        .manager
        .snapshot(&scan_id)
        .unwrap()
        .failure
        .expect("a recorded failure");
    assert_eq!(failure.code, "TARGET_DISCONNECTED");
    assert!(failure.retryable);
    assert_eq!(node_count(&h.dirs, &scan_id), 0);
}

/// The watchdog counts a *streak*, not a total. A share that is merely
/// unreliable — a few network blips separated by an ordinary access-denied —
/// must not be declared disconnected, or every locked folder on a busy file
/// server would end scans early.
#[test]
fn an_interleaved_non_network_error_resets_the_disconnect_streak() {
    let h = harness(network_config(8));
    const TOTAL: i64 = 2_000;
    let scanner = Arc::new(
        MockScanner::new(records(TOTAL, "\\\\fs01\\share"), Vec::new()).with_faults(vec![
            RecordFault::new(200, 5, netname_deleted(1)),
            RecordFault::new(400, 1, access_denied(1)),
            RecordFault::new(600, 5, netname_deleted(2)),
            RecordFault::new(800, 1, access_denied(2)),
            RecordFault::new(1_000, 5, netname_deleted(3)),
        ]),
    );
    let scan_id = start(
        &h,
        "flaky share",
        target("\\\\fs01\\share", TargetKind::UncPath),
        scanner,
    )
    .scan_id;

    assert_eq!(
        h.manager.wait(&scan_id, WAIT),
        Some(ScanState::CompletedWithErrors)
    );
    let snapshot = h.manager.snapshot(&scan_id).unwrap();
    assert!(
        snapshot.failure.is_none(),
        "15 network errors in bursts of 5 are not a disconnect: {:?}",
        snapshot.failure
    );
    assert_eq!(
        snapshot.metrics.network_error_streak, 5,
        "the streak must reset at every non-network error"
    );
    assert_eq!(snapshot.metrics.errors_written, 17);
    assert_eq!(
        node_count(&h.dirs, &scan_id),
        TOTAL,
        "the scan ran to completion"
    );
}

// ---------------------------------------------------------------------------
// 4. Low disk space
//
// A test suite may not fill a developer's disk or a shared CI runner's, so
// nothing here produces a genuine ENOSPC. What IS proven:
//
//   * an out-of-space failure keeps its identity from the writer all the way to
//     the terminal outcome the UI reads, instead of collapsing into
//     "a database error occurred";
//   * the OS-level conversion classifies this platform's out-of-space errno;
//   * a failed export leaves nothing behind at the destination — the contract
//     that makes running out of space survivable in the first place.
//
// What is NOT proven, and would need a size-limited volume (a loopback image
// on macOS/Linux, a small VHD on Windows):
//
//   * that SQLite raises SQLITE_FULL rather than a generic SQLITE_IOERR when a
//     scan database hits the end of the volume;
//   * that `VACUUM INTO` in the package exporter — which materialises a full
//     copy of the scan database before a single zip byte is written, and is
//     therefore where a disk-full most likely lands — fails cleanly;
//   * anything at all about Windows' ERROR_DISK_FULL/ERROR_HANDLE_DISK_FULL
//     paths, which compile and run only in CI (ADR-011).
// ---------------------------------------------------------------------------

/// A `PipelineWriter` that reports the volume as full after `fail_after`
/// batches. The failure is injected; its *shape* is exactly what
/// `AppError::from(rusqlite::Error)` produces for `SQLITE_FULL`
/// (asserted in `src/error.rs`'s unit tests).
struct DiskFullWriter {
    batches: u64,
    fail_after: u64,
    finalized: Arc<Mutex<Option<ScanState>>>,
}

impl PipelineWriter for DiskFullWriter {
    fn write_records(&mut self, _batch: &[FileRecord]) -> AppResult<()> {
        if self.batches >= self.fail_after {
            return Err(AppError::disk_full("database or disk is full"));
        }
        self.batches += 1;
        Ok(())
    }

    fn write_errors(&mut self, _errors: &[ScanErrorRecord]) -> AppResult<()> {
        Ok(())
    }

    fn finalize(self: Box<Self>, state: ScanState, _completed_at: i64) -> AppResult<()> {
        *self.finalized.lock().unwrap() = Some(state);
        Ok(())
    }
}

#[test]
fn a_full_disk_is_reported_as_a_full_disk_not_a_generic_database_error() {
    let finalized = Arc::new(Mutex::new(None));
    let scanner: Arc<dyn Scanner> = Arc::new(MockScanner::new(records(2_000, "D:\\Data"), vec![]));
    let mut progress_events = 0;
    let mut finalizing = || {};
    let outcome = run_pipeline(PipelineRun {
        scanner,
        target: target("D:\\Data", TargetKind::LocalFolder),
        options: ScanOptions::default(),
        writer: Box::new(DiskFullWriter {
            batches: 0,
            fail_after: 3,
            finalized: Arc::clone(&finalized),
        }),
        control: ScanControl::new(),
        config: PipelineConfig {
            batch_size: 100,
            queue_capacity_batches: 2,
            progress_interval: Duration::from_millis(5),
            network_error_streak_limit: None,
        },
        pause: None,
        progress: ProgressCell::new(ScanPhase::Queued),
        on_progress: &mut |_| progress_events += 1,
        on_finalizing: &mut finalizing,
        now_ms: || 42,
    });

    assert_eq!(outcome.state, ScanState::Failed);
    let failure = outcome.failure.expect("a recorded failure");
    assert_eq!(
        failure.code, DISK_FULL,
        "the UI has to be able to say 'free some space', which it cannot do \
         from SQLITE_FAILURE"
    );
    assert_eq!(failure.category, ErrorCategory::Filesystem);
    assert!(
        !failure.retryable,
        "retrying writes the same bytes to the same full disk"
    );
    assert_eq!(
        outcome.metrics.records_written, 300,
        "the batches that fit are still committed"
    );
    assert_eq!(
        *finalized.lock().unwrap(),
        Some(ScanState::Failed),
        "a full disk must not skip finalize; the partial scan is still labelled"
    );
}

/// `ENOSPC` here; `ERROR_DISK_FULL` (112) and `ERROR_HANDLE_DISK_FULL` (39) on
/// Windows. Only this platform's number is exercised by a run of the suite —
/// the Windows numbers run only in the Windows CI job (ADR-011).
#[cfg(windows)]
const NO_SPACE: i32 = 112;
#[cfg(not(windows))]
const NO_SPACE: i32 = 28;

#[test]
fn an_out_of_space_os_error_does_not_arrive_as_a_plain_io_error() {
    let err = AppError::from(std::io::Error::from_raw_os_error(NO_SPACE));
    assert_eq!(err.code, DISK_FULL);
    assert_eq!(err.category, ErrorCategory::Filesystem);
    assert_eq!(err.os_code, Some(NO_SPACE), "the errno is still plumbed");
    assert!(!err.retryable);
}

// --- The export part-file contract ----------------------------------------

/// Forwards to a real `SqliteQueryService` and trips the cancellation token on
/// the Nth `search_nodes` call, so the CSV exporter fails *after* it has
/// written real rows into its `.part` file. Cancelling from a timer thread
/// would be a race; this is deterministic.
struct CancelOnNthSearch {
    inner: Arc<SqliteQueryService>,
    cancel: CancellationToken,
    trip_on: u32,
    calls: AtomicU32,
}

impl QueryService for CancelOnNthSearch {
    fn scope_summary(&self, scan_id: &ScanId, node_id: Option<NodeId>) -> AppResult<ScopeSummary> {
        self.inner.scope_summary(scan_id, node_id)
    }

    fn list_children(
        &self,
        scan_id: &ScanId,
        parent_id: Option<NodeId>,
        sort: SortSpec,
        page: PageRequest,
    ) -> AppResult<Page<NodeEntry>> {
        self.inner.list_children(scan_id, parent_id, sort, page)
    }

    fn largest_files(
        &self,
        scan_id: &ScanId,
        scope: Option<NodeId>,
        limit: u32,
    ) -> AppResult<Breakdown<NodeEntry>> {
        self.inner.largest_files(scan_id, scope, limit)
    }

    fn search_nodes(&self, scan_id: &ScanId, request: &SearchRequest) -> AppResult<SearchResult> {
        let result = self.inner.search_nodes(scan_id, request)?;
        if self.calls.fetch_add(1, Ordering::SeqCst) + 1 == self.trip_on {
            self.cancel.cancel();
        }
        Ok(result)
    }

    fn extension_breakdown(
        &self,
        scan_id: &ScanId,
        scope: Option<NodeId>,
        limit: u32,
    ) -> AppResult<Breakdown<ExtensionStat>> {
        self.inner.extension_breakdown(scan_id, scope, limit)
    }

    fn age_breakdown(
        &self,
        scan_id: &ScanId,
        request: &AgeBreakdownRequest,
    ) -> AppResult<AgeBreakdown> {
        self.inner.age_breakdown(scan_id, request)
    }

    fn owner_breakdown(
        &self,
        scan_id: &ScanId,
        request: &OwnerBreakdownRequest,
    ) -> AppResult<Breakdown<OwnerStat>> {
        self.inner.owner_breakdown(scan_id, request)
    }

    fn scan_errors(&self, scan_id: &ScanId, page: PageRequest) -> AppResult<Page<ScanErrorEntry>> {
        self.inner.scan_errors(scan_id, page)
    }

    fn node_ancestry(&self, scan_id: &ScanId, node_id: NodeId) -> AppResult<Vec<NodeEntry>> {
        self.inner.node_ancestry(scan_id, node_id)
    }
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

fn vacuum_path(dest: &Path) -> PathBuf {
    let mut name = dest.as_os_str().to_owned();
    name.push(".vacuum.tmp");
    PathBuf::from(name)
}

/// A completed scan with more rows than one page, so a report export has to
/// fetch at least twice.
fn completed_scan(h: &Harness, files: u64) -> ScanId {
    let scan_id = start(
        h,
        "export source",
        target("D:\\Data", TargetKind::LocalFolder),
        Arc::new(MockScanner::generated(FixtureSpec {
            files,
            ..FixtureSpec::tiny(31)
        })),
    )
    .scan_id;
    let state = h.manager.wait(&scan_id, WAIT).expect("the scan finished");
    assert!(
        matches!(state, ScanState::Completed | ScanState::CompletedWithErrors),
        "{state:?}"
    );
    scan_id
}

/// The contract that makes a full disk survivable: a report is written to
/// `<dest>.part` and only renamed into place after a successful flush, so an
/// export that dies part-way leaves the user's chosen path untouched rather
/// than a truncated file that looks like a report.
///
/// The failure here is a cancellation rather than an ENOSPC — see the section
/// comment — but it exercises the same `PartFileGuard` drop path that a
/// write error would.
#[test]
fn a_failed_report_export_leaves_nothing_at_the_destination() {
    let h = harness(ScanResourceConfig::default());
    let scan_id = completed_scan(&h, 3_000);

    let cancel = CancellationToken::new();
    let query = CancelOnNthSearch {
        inner: Arc::new(SqliteQueryService::new(h.dirs.clone())),
        cancel: cancel.clone(),
        // 1 = the cursor's own first page; trip on the second so a full page of
        // rows is already sitting in the `.part` file when the export gives up.
        trip_on: 2,
        calls: AtomicU32::new(0),
    };

    let dest = h.dirs.root().join("report.csv");
    let mut rows_seen = 0u64;
    let err = export_csv(
        &query,
        &ReportScope {
            scan_id: scan_id.clone(),
            dataset: ReportDataset::Files,
            filter: NodeFilter::default(),
            sort: SortSpec::default(),
            size_mode: SizeMode::Logical,
            scope_label: Some("D:\\Data".into()),
            filter_labels: Vec::new(),
            now_ms: 1_760_000_000_000,
            stale_after_days: 365,
        },
        &dest,
        &cancel,
        &mut |rows, _| rows_seen = rows,
    )
    .expect_err("the export was cancelled");

    assert_eq!(err.code, "REPORT_EXPORT_CANCELLED");
    assert!(
        rows_seen > 0,
        "the export must have written real rows before failing, or this proves \
         nothing about the part-file guard"
    );
    assert!(
        !dest.exists(),
        "the destination must never exist unless the export finished"
    );
    assert!(
        !part_path(&dest).exists(),
        "the .part scratch file must be cleaned up: {}",
        part_path(&dest).display()
    );
}

/// Same contract for `.omniscan`, which has two scratch files: the `.part`
/// archive and the `.vacuum.tmp` database copy `VACUUM INTO` materialises
/// before a single zip byte is written.
#[test]
fn a_failed_package_export_leaves_neither_a_part_file_nor_a_vacuum_copy() {
    let h = harness(ScanResourceConfig::default());
    let scan_id = completed_scan(&h, 2_000);

    let cancel = CancellationToken::new();
    cancel.cancel();
    let dest = h.dirs.root().join("out").join("scan.omniscan");
    let err = {
        let catalog = h.catalog.lock().unwrap();
        export_scan(
            &h.dirs,
            &catalog,
            &scan_id,
            true,
            &dest,
            &cancel,
            &mut |_, _| {},
        )
        .expect_err("the export was cancelled")
    };

    assert_eq!(err.code, "EXPORT_CANCELLED");
    assert!(!dest.exists(), "no half-written package at the destination");
    assert!(
        !part_path(&dest).exists(),
        "the .part archive must be removed"
    );
    assert!(
        !vacuum_path(&dest).exists(),
        "the VACUUM INTO scratch copy must be removed; it is a full second \
         copy of the scan database and leaking it on a full disk is the worst \
         possible outcome"
    );
}

/// The retry helper is only worth having if the batch writer actually uses it.
///
/// `pipeline.rs` treats any writer error as fatal and kills the scan, so before
/// this wiring a single unlucky moment of lock contention -- a concurrent
/// reader finishing a snapshot, a backup agent touching the file -- could end a
/// scan that was minutes from finishing. The test holds a write lock, releases
/// it from another thread part-way through the writer's patience window, and
/// asserts the batch lands anyway.
#[test]
fn a_batch_write_survives_a_lock_that_clears_while_it_waits() {
    let (_tmp, dirs) = storage();
    let scan_id = ScanId::new("scan-writer-retry");
    let (holder, target) = contending_pair(&dirs, &scan_id);
    // The writer is built *before* the lock is taken: `ScanWriter::new` reads
    // metadata and is not itself retried, and this test is about the batch
    // write. Both connections have `busy_timeout` at zero (see
    // `contending_pair`), so nothing below can be absorbed by SQLite's own
    // waiting -- if the batch lands, the retry loop re-ran it.
    let mut writer = ScanWriter::new(target).unwrap();
    holder
        .connection()
        .execute_batch("BEGIN IMMEDIATE")
        .unwrap();

    let released = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&released);
    let unlock = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(40));
        holder.connection().execute_batch("COMMIT").unwrap();
        flag.store(true, Ordering::SeqCst);
        holder
    });

    writer
        .write_records(&records(64, "D:\\Retry"))
        .expect("the batch must survive contention that clears inside the retry window");

    let holder = unlock.join().unwrap();
    assert!(
        released.load(Ordering::SeqCst),
        "the lock holder must have committed before the write was allowed through"
    );
    drop(holder);

    assert_eq!(
        writer.records_written(),
        64,
        "a retried batch must be counted once, not once per attempt"
    );
    let rows: i64 = writer
        .db()
        .connection()
        .query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        rows, 64,
        "every row of the retried batch is committed exactly once"
    );
}
