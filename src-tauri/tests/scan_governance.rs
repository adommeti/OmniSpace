//! Multi-scan governance integration tests (Phase 08 acceptance,
//! TEST_STRATEGY.md §5 "Performance assertions", whose list this file covers:
//! peak bounded-channel occupancy, worker budgets and cancellation under load).
//!
//! Everything drives the real `ScanManager` against real per-scan SQLite
//! databases in a `tempfile::tempdir()`. The "network" target is a mock scanner
//! that emits some records and then a burst of `ERROR_NETNAME_DELETED`, which
//! is how a share that disappears mid-scan announces itself.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use omnispace_lib::db::{AppDirs, CatalogDb, CatalogScan, ScanDb};
use omnispace_lib::diagnostics::scan_diagnostics;
use omnispace_lib::domain::{
    FileRecord, NodeId, ObjectType, ScanErrorRecord, ScanId, ScanOptions, ScanPhase, ScanProfile,
    ScanState, ScanTarget, TargetKind,
};
use omnispace_lib::fixtures::FixtureSpec;
use omnispace_lib::query::{QueryService, SqliteQueryService};
use omnispace_lib::scan::orchestrator::TERMINAL_SESSION_RETENTION;
use omnispace_lib::scan::{
    CollectingEvents, MockScanner, ScanEventSink, ScanManager, ScanResourceConfig, ScanSummary,
    Scanner, StartScan,
};

/// Anti-hang guard, not an expectation: every wait in this file returns the
/// moment its condition holds, so the bound only decides how long a genuine
/// deadlock takes to fail. It is sized for the slowest CI runner, which runs
/// every test binary at once and has been measured at 4x its own best time.
const WAIT: Duration = Duration::from_secs(60);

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

fn base_config() -> ScanResourceConfig {
    ScanResourceConfig {
        max_concurrent_scans: 3,
        global_worker_budget: 4,
        max_workers_per_scan: 2,
        network_worker_budget: 2,
        max_workers_per_network_scan: 1,
        batch_size: 100,
        queue_capacity_batches: 2,
        progress_interval_ms: 50,
        heartbeat_interval_ms: 1_000,
        network_error_streak_limit: 8,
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
    workers: usize,
) -> ScanSummary {
    h.manager
        .start_scan(StartScan {
            target,
            options: ScanOptions {
                worker_budget: workers,
                ..ScanOptions::default()
            },
            display_name: display_name.into(),
            scanner,
        })
        .unwrap()
}

/// Records for the "share" scan: enough to prove partial results survive.
fn records(n: i64) -> Vec<FileRecord> {
    (1..=n)
        .map(|id| FileRecord {
            node_id: NodeId(id),
            parent_id: (id != 1).then_some(NodeId(1)),
            depth: u32::from(id != 1),
            name: format!("n{id}"),
            display_path: format!("\\\\fs01\\share\\n{id}"),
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

/// `ERROR_NETNAME_DELETED` against every remaining path.
fn disconnect_errors(n: usize) -> Vec<ScanErrorRecord> {
    (0..n)
        .map(|i| ScanErrorRecord {
            node_id: None,
            path: format!("\\\\fs01\\share\\d{i}"),
            phase: "enumerate".into(),
            os_code: Some(64),
            message: "The specified network name is no longer available".into(),
        })
        .collect()
}

/// Poll until `predicate` holds. Bounded by [`WAIT`], the same guard as
/// `ScanManager::wait`, because these are liveness conditions ("the scan parks
/// at a job boundary", "the freed slot is reused") whose *timing* is not what
/// the tests assert. A short bound here turned scheduler jitter on a loaded
/// runner into failures that read like governance bugs.
fn wait_for(mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        sleep(Duration::from_millis(5));
    }
    false
}

fn catalog_row(h: &Harness, scan_id: &ScanId) -> CatalogScan {
    h.catalog
        .lock()
        .unwrap()
        .get_scan(scan_id)
        .unwrap()
        .expect("catalog row")
}

fn node_count(h: &Harness, scan_id: &ScanId) -> u64 {
    ScanDb::open_read_only(h.dirs.scan_db(scan_id).unwrap())
        .unwrap()
        .metadata()
        .unwrap()
        .file_count
}

// ---------------------------------------------------------------------------
// Acceptance: three scans, one cancelled, one disconnected, one queried
// ---------------------------------------------------------------------------

#[test]
fn three_scans_stay_isolated_under_a_bounded_global_budget() {
    let h = harness(base_config());

    // (1) a long local scan, (2) an SMB share that drops mid-scan,
    // (3) a small local scan that must finish untouched by the other two.
    let long = start(
        &h,
        "long local",
        target("D:\\Data", TargetKind::LocalFolder),
        Arc::new(MockScanner::generated(FixtureSpec {
            files: 120_000,
            ..FixtureSpec::tiny(41)
        })),
        2,
    )
    .scan_id;
    let share = start(
        &h,
        "share",
        target("\\\\fs01\\share", TargetKind::UncPath),
        Arc::new(
            MockScanner::new(records(400), disconnect_errors(40))
                .with_batch_delay(Duration::from_millis(2)),
        ),
        2,
    )
    .scan_id;
    let small = start(
        &h,
        "small local",
        target("E:\\Reports", TargetKind::LocalFolder),
        Arc::new(MockScanner::generated(FixtureSpec {
            files: 2_000,
            ..FixtureSpec::tiny(42)
        })),
        2,
    )
    .scan_id;

    // Bounded global concurrency: three scans, four permits, nothing starves
    // and nothing is over-committed.
    assert!(
        wait_for(|| {
            h.manager
                .list_sessions()
                .iter()
                .filter(|s| s.state == ScanState::Running)
                .count()
                >= 2
        }),
        "scans must run concurrently"
    );
    let resources = h.manager.resources();
    assert!(resources.metadata_workers.in_use <= resources.metadata_workers.capacity);
    assert!(resources.network_workers.in_use <= resources.network_workers.capacity);
    assert!(h.manager.governor().running_scans() <= h.manager.config().max_concurrent_scans);
    for session in h.manager.list_sessions() {
        if session.state == ScanState::Running {
            assert!(session.workers >= 1, "{session:?} has no worker");
            if session.network {
                assert!(
                    session.workers <= h.manager.config().max_workers_per_network_scan,
                    "the SMB scan must stay inside the network preset"
                );
            }
        }
    }

    // Cancel the long one; the others must be untouched.
    h.manager.cancel(&long).unwrap();
    assert_eq!(h.manager.wait(&long, WAIT), Some(ScanState::Cancelled));

    // The share "disconnects": partial results are kept and clearly labelled.
    assert_eq!(
        h.manager.wait(&share, WAIT),
        Some(ScanState::CompletedWithErrors)
    );
    let share_summary = h.manager.summary(&share).unwrap();
    let failure = share_summary.failure.expect("disconnect is reported");
    assert_eq!(failure.code, "TARGET_DISCONNECTED");
    assert!(failure.retryable, "reconnect and scan again");
    assert!(share_summary.error_count > 0);
    assert!(
        node_count(&h, &share) > 0,
        "everything scanned before the interruption is kept"
    );

    // The third scan completes and is fully queryable.
    let state = h.manager.wait(&small, WAIT).expect("small scan finished");
    // The fixture injects a couple of denied folders of its own; what matters
    // is that it finished on its own terms and carries no failure from the
    // cancelled or disconnected scans.
    assert!(
        matches!(state, ScanState::Completed | ScanState::CompletedWithErrors),
        "unaffected by the other two: {state:?}"
    );
    assert!(h.manager.summary(&small).unwrap().failure.is_none());
    let query = SqliteQueryService::new(h.dirs.clone());
    let summary = query.scope_summary(&small, None).unwrap();
    assert_eq!(
        summary.file_count,
        h.manager.summary(&small).unwrap().file_count
    );
    assert!(summary.file_count > 0 && !summary.partial);
    let errors = query
        .scan_errors(
            &small,
            omnispace_lib::query::PageRequest {
                offset: 0,
                limit: 50,
            },
        )
        .unwrap();
    assert!(
        errors.items.iter().all(|e| !e.path.contains("fs01")),
        "the disconnected share's errors never leak into another scan's database"
    );

    // Databases stay separate and every resource comes back.
    assert_ne!(
        h.dirs.scan_db(&long).unwrap(),
        h.dirs.scan_db(&small).unwrap()
    );
    assert!(wait_for(|| h.manager.active_count() == 0));
    let resources = h.manager.resources();
    assert_eq!(
        resources.metadata_workers.available,
        resources.metadata_workers.capacity
    );
    assert_eq!(resources.admission.in_use, 0);
    assert_eq!(catalog_row(&h, &long).state, ScanState::Cancelled);
    assert_eq!(catalog_row(&h, &small).state, state);
    assert_eq!(
        catalog_row(&h, &small).phase,
        None,
        "a finished scan has no live phase"
    );
}

// ---------------------------------------------------------------------------
// Pause: resources really come back, and the partial scan stays inspectable
// ---------------------------------------------------------------------------

#[test]
fn pausing_a_scan_frees_its_slot_and_workers_for_a_queued_scan() {
    // One slot, one worker: the second scan can only run once the first parks.
    let h = harness(ScanResourceConfig {
        max_concurrent_scans: 1,
        global_worker_budget: 1,
        max_workers_per_scan: 1,
        batch_size: 100,
        queue_capacity_batches: 2,
        progress_interval_ms: 25,
        heartbeat_interval_ms: 1_000,
        ..ScanResourceConfig::default()
    });

    let first = start(
        &h,
        "first",
        target("D:\\Data", TargetKind::LocalFolder),
        Arc::new(
            MockScanner::generated(FixtureSpec {
                files: 200_000,
                ..FixtureSpec::tiny(51)
            })
            .with_batch_delay(Duration::from_millis(1)),
        ),
        1,
    )
    .scan_id;
    let second = start(
        &h,
        "second",
        target("E:\\Reports", TargetKind::LocalFolder),
        Arc::new(MockScanner::generated(FixtureSpec {
            files: 500,
            ..FixtureSpec::tiny(52)
        })),
        1,
    )
    .scan_id;

    assert!(wait_for(
        || h.manager.snapshot(&first).unwrap().state == ScanState::Running
    ));
    assert_eq!(
        h.manager.snapshot(&second).unwrap().state,
        ScanState::Queued
    );

    // Pausing is only offered while enumerating; a queued scan holds nothing
    // and says so instead of pretending.
    assert_eq!(
        h.manager.pause(&second).unwrap_err().code,
        "SCAN_NOT_PAUSABLE"
    );

    h.manager.pause(&first).unwrap();
    assert!(
        wait_for(|| h.manager.snapshot(&first).unwrap().state == ScanState::Paused),
        "the scanner parks at a job boundary"
    );
    let paused = h.manager.snapshot(&first).unwrap();
    assert_eq!(paused.workers, 0, "a paused scan holds no worker");
    assert!(paused.progress.records_committed > 0);
    assert_eq!(
        catalog_row(&h, &first).phase,
        Some(ScanPhase::Enumerating),
        "lifecycle metadata is persisted while paused"
    );
    assert!(catalog_row(&h, &first).heartbeat_at.is_some());

    // The queued scan gets the freed slot and runs to completion.
    let second_state = h.manager.wait(&second, WAIT).expect("second finished");
    assert!(matches!(
        second_state,
        ScanState::Completed | ScanState::CompletedWithErrors
    ));

    // Partial results of the paused scan are inspectable meanwhile.
    let query = SqliteQueryService::new(h.dirs.clone());
    let partial = query.scope_summary(&first, None).unwrap();
    assert!(partial.partial, "still running, so provisional");

    h.manager.resume(&first).unwrap();
    assert!(
        wait_for(|| h.manager.snapshot(&first).unwrap().state == ScanState::Running),
        "resume re-acquires the same worker allowance"
    );
    assert_eq!(h.manager.snapshot(&first).unwrap().workers, 1);
    assert!(h.manager.snapshot(&first).unwrap().paused_ms > 0);

    h.manager.cancel(&first).unwrap();
    assert_eq!(h.manager.wait(&first, WAIT), Some(ScanState::Cancelled));
    let resources = h.manager.resources();
    assert_eq!(
        resources.metadata_workers.available,
        resources.metadata_workers.capacity
    );
}

#[test]
fn cancelling_a_paused_scan_keeps_what_it_had_already_committed() {
    let h = harness(base_config());
    let scan = start(
        &h,
        "paused then cancelled",
        target("D:\\Data", TargetKind::LocalFolder),
        Arc::new(
            MockScanner::generated(FixtureSpec {
                files: 200_000,
                ..FixtureSpec::tiny(61)
            })
            .with_batch_delay(Duration::from_millis(1)),
        ),
        2,
    )
    .scan_id;
    // Wait for a committed batch, not merely for `pausable`. The two are not
    // the same instant: a session becomes pausable as soon as it is running,
    // which can be before the writer has flushed its first batch. Pausing in
    // that window leaves nothing on disk, and the `file_count > 0` assertion at
    // the end of this test -- the assertion the test is named after -- fails on
    // a scan that behaved perfectly. That is exactly how it failed
    // intermittently on the Linux runner.
    assert!(wait_for(|| h
        .manager
        .snapshot(&scan)
        .unwrap()
        .progress
        .records_committed
        > 0));
    assert!(h.manager.snapshot(&scan).unwrap().pausable);
    h.manager.pause(&scan).unwrap();
    assert!(wait_for(
        || h.manager.snapshot(&scan).unwrap().state == ScanState::Paused
    ));

    h.manager.cancel(&scan).unwrap();
    assert_eq!(h.manager.wait(&scan, WAIT), Some(ScanState::Cancelled));
    let meta = ScanDb::open_read_only(h.dirs.scan_db(&scan).unwrap())
        .unwrap()
        .metadata()
        .unwrap();
    assert_eq!(meta.state, ScanState::Cancelled);
    assert!(meta.aggregates_ready, "the partial database is finalized");
    assert!(meta.file_count > 0);
}

// ---------------------------------------------------------------------------
// Diagnostics
// ---------------------------------------------------------------------------

#[test]
fn diagnostics_report_throughput_and_queue_pressure_without_secrets() {
    let h = harness(ScanResourceConfig {
        batch_size: 100,
        queue_capacity_batches: 2,
        progress_interval_ms: 25,
        ..base_config()
    });
    let scan = start(
        &h,
        "diagnosed",
        target("D:\\Data", TargetKind::LocalFolder),
        Arc::new(
            MockScanner::generated(FixtureSpec {
                files: 40_000,
                ..FixtureSpec::tiny(71)
            })
            .with_batch_delay(Duration::from_millis(1)),
        ),
        2,
    )
    .scan_id;

    assert!(wait_for(|| {
        let d = scan_diagnostics(&h.manager, 1_786_797_296_789);
        d.running_scans == 1 && d.records_per_second > 0.0
    }));
    let live = scan_diagnostics(&h.manager, 1_786_797_296_789);
    assert_eq!(live.resources.batch_size, 100);
    assert_eq!(live.resources.queue_capacity_batches, 2);
    assert!(live.sessions.iter().all(|s| s.requested_workers >= 1));
    let json = serde_json::to_string(&live).unwrap();
    for forbidden in ["password", "credential", "apiKey", "token"] {
        assert!(!json.contains(forbidden), "diagnostics leaked {forbidden}");
    }

    let state = h.manager.wait(&scan, WAIT).unwrap();
    assert!(matches!(
        state,
        ScanState::Completed | ScanState::CompletedWithErrors
    ));
    let done = scan_diagnostics(&h.manager, 1_786_797_296_789);
    assert_eq!(done.running_scans, 0);
    let session = &done.sessions[0];
    assert!(session.metrics.records_written > 0);
    assert!(session.metrics.elapsed_ms > 0);
    assert!(
        session.metrics.peak_queue_depth <= 2 + 2,
        "queue occupancy stays inside the documented bound: {:?}",
        session.metrics
    );
    assert!(
        h.events.for_scan(&scan).len() > 1,
        "state/progress events were emitted"
    );
}

/// The counters the active-scan dashboard renders (`ResourcePanel`,
/// `ActiveScanCard`) must describe the scan that is running *now*. They used to
/// be harvested only after the producer thread was joined, so every snapshot
/// taken during a scan reported zeros and the panel was decorative.
#[test]
fn queue_metrics_are_truthful_while_the_scan_is_still_running() {
    let h = harness(ScanResourceConfig {
        // A small batch and a single queued batch: a mock scanner that costs
        // nothing outruns SQLite immediately, so the writer really does push
        // back and both counters really do move.
        batch_size: 100,
        queue_capacity_batches: 1,
        progress_interval_ms: 50,
        ..base_config()
    });
    let scan = start(
        &h,
        "live metrics",
        target("D:\\Data", TargetKind::LocalFolder),
        Arc::new(MockScanner::generated(FixtureSpec {
            files: 400_000,
            ..FixtureSpec::tiny(81)
        })),
        2,
    )
    .scan_id;

    let observed: Arc<Mutex<Option<_>>> = Arc::new(Mutex::new(None));
    assert!(
        wait_for(|| {
            let s = h.manager.snapshot(&scan).unwrap();
            if s.state.is_terminal() {
                return false;
            }
            if s.metrics.records_written > 0
                && s.metrics.batches_written > 0
                && s.metrics.elapsed_ms > 0
                && s.metrics.peak_queue_depth > 0
                && s.metrics.backpressure_waits > 0
            {
                *observed.lock().unwrap() = Some(s);
                return true;
            }
            false
        }),
        "live queue depth and backpressure must be visible before the scan ends"
    );

    let live = observed.lock().unwrap().clone().unwrap();
    assert!(
        !live.state.is_terminal(),
        "the sample was taken while the scan was still running: {live:?}"
    );
    assert!(
        live.metrics.peak_queue_depth <= 1 + 2,
        "still inside the documented bound: {:?}",
        live.metrics
    );
    assert!(live.metrics.progress_events > 0);

    h.manager.cancel(&scan).unwrap();
    assert_eq!(h.manager.wait(&scan, WAIT), Some(ScanState::Cancelled));

    // The final harvest can only have moved forward from what was observed.
    let done = h.manager.snapshot(&scan).unwrap().metrics;
    assert!(done.records_written >= live.metrics.records_written);
    assert!(done.backpressure_waits >= live.metrics.backpressure_waits);
    assert!(done.elapsed_ms >= live.metrics.elapsed_ms);
}

// ---------------------------------------------------------------------------
// Registry retention: a session is a cache, the catalog row is the record
// ---------------------------------------------------------------------------

#[test]
fn a_long_lived_manager_does_not_accumulate_finished_sessions() {
    let config = ScanResourceConfig {
        max_concurrent_scans: 2,
        max_registered_scans: 4,
        global_worker_budget: 2,
        max_workers_per_scan: 1,
        batch_size: 100,
        queue_capacity_batches: 2,
        progress_interval_ms: 50,
        ..base_config()
    };
    let h = harness(config);
    let registry_bound = TERMINAL_SESSION_RETENTION + config.max_registered_scans;

    let runs = TERMINAL_SESSION_RETENTION * 5;
    let mut ids = Vec::with_capacity(runs);
    for i in 0..runs {
        let id = start(
            &h,
            &format!("scan {i}"),
            target(&format!("D:\\Vol{i}"), TargetKind::LocalFolder),
            Arc::new(MockScanner::generated(FixtureSpec {
                files: 40,
                directories: 4,
                ..FixtureSpec::tiny(900 + i as u64)
            })),
            1,
        )
        .scan_id;
        assert!(h.manager.wait(&id, WAIT).is_some(), "scan {i} finished");
        assert!(
            h.manager.list_sessions().len() <= registry_bound,
            "after {} scans the registry holds {} sessions (bound {registry_bound})",
            i + 1,
            h.manager.list_sessions().len()
        );
        ids.push(id);
    }

    // Everything ever run is still listed — from the catalog, which is where
    // the authoritative counters live.
    let summaries = h.manager.list_summaries().unwrap();
    assert_eq!(summaries.len(), runs);
    assert!(summaries.iter().all(|s| s.state.is_terminal()));

    // The scan that just finished is still cached, so the dashboard's
    // "just finished" affordance keeps working.
    let newest = ids.last().unwrap();
    assert!(h.manager.snapshot(newest).is_ok());
    assert!(h.manager.snapshot(newest).unwrap().state.is_terminal());

    // The oldest one was evicted: a dropped cache entry, not a lost record.
    let oldest = &ids[0];
    assert_eq!(
        h.manager.snapshot(oldest).unwrap_err().code,
        "SCAN_NOT_FOUND",
        "the in-memory session is gone"
    );
    let summary = h.manager.summary(oldest).unwrap();
    assert!(summary.state.is_terminal());
    assert!(summary.file_count > 0, "counters survive in the catalog");
    // Cancel stays idempotent for an evicted scan; it must not regress to
    // SCAN_NOT_FOUND, which is reserved for a scan nobody has ever heard of.
    assert!(h.manager.cancel(oldest).unwrap().is_terminal());
    assert_eq!(
        h.manager
            .cancel(&ScanId::new("scan-never-existed"))
            .unwrap_err()
            .code,
        "SCAN_NOT_FOUND"
    );

    // Diagnostics is built from the registry, so it is bounded too.
    let d = scan_diagnostics(&h.manager, 1_786_797_296_789);
    assert!(d.sessions.len() <= registry_bound);
    assert_eq!(d.running_scans, 0);
}
