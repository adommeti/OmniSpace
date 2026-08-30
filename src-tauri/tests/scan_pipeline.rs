//! Scan orchestration integration tests (TEST_STRATEGY.md §5 "Performance
//! assertions"): concurrency, cancellation, backpressure and recovery.
//!
//! Everything here drives the real `ScanManager` / `run_pipeline` against real
//! per-scan SQLite databases inside a `tempfile::tempdir()`, using the
//! deterministic fixture generator as the scanner. Expectations are computed
//! independently by replaying the same fixture into a `CollectingSink`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use omnispace_lib::db::{AppDirs, CatalogDb, CatalogScan, NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    FileRecord, NodeId, ObjectType, ScanControl, ScanErrorRecord, ScanId, ScanMetadata,
    ScanOptions, ScanPhase, ScanProfile, ScanProgress, ScanSource, ScanState, ScanTarget,
    TargetKind,
};
use omnispace_lib::fixtures::{generate, CollectingSink, FixtureManifest, FixtureSpec};
use omnispace_lib::query::{PageRequest, QueryService, SortSpec, SqliteQueryService};
use omnispace_lib::scan::pipeline::{
    run_pipeline, CountingWriter, CountingWriterView, PipelineConfig, PipelineOutcome, PipelineRun,
    ProgressCell,
};
use omnispace_lib::scan::{
    recover_incomplete_scans, CollectingEvents, MockScanner, ScanEventKind, ScanEventSink,
    ScanManager, ScanResourceConfig, ScanSummary, Scanner, StartScan,
};
use omnispace_lib::AppResult;

/// Generous: the work itself takes well under a second, this only guards
/// against a deadlock turning into a hung test run. Sized for the slowest
/// observed environment rather than this machine — the Windows CI runner runs
/// every test binary at once and has taken past a minute for a single scan.
const WAIT: Duration = Duration::from_secs(180);

/// Poll until `predicate` holds, bounded by [`WAIT`]. Tests that need a scan
/// to be in a particular state wait for that state rather than sleeping a
/// fixed interval and hoping the scheduler agreed: a sleep is a race in both
/// directions on a runner that is either slower or faster than the one the
/// interval was tuned on.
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

/// `PipelineMetrics::peak_queue_depth` counts a message from the moment the
/// scanner commits to sending it (before the channel handoff) until the writer
/// has *received and uncounted* it, so it may read `queue_capacity_batches + 2`:
/// the queued messages, the one being handed over, and the one just received.
/// That is the documented bound (`src/scan/pipeline.rs`, `QueueStats`).
const REPORTED_QUEUE_DEPTH_SLACK: usize = 2;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn target() -> ScanTarget {
    ScanTarget {
        display_path: "D:\\Data".into(),
        internal_path: "\\\\?\\D:\\Data".into(),
        target_kind: TargetKind::LocalFolder,
        scan_profile: ScanProfile::Standard,
    }
}

fn storage() -> (TempDir, AppDirs, CatalogDb) {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
    dirs.ensure().unwrap();
    let catalog = CatalogDb::open(dirs.catalog_db()).unwrap();
    (tmp, dirs, catalog)
}

/// A manager over a fresh temp app-data root. The `TempDir` must stay alive for
/// the duration of the test.
fn manager(
    config: ScanResourceConfig,
    events: Arc<dyn ScanEventSink>,
) -> (TempDir, Arc<ScanManager>, AppDirs, Arc<Mutex<CatalogDb>>) {
    let (tmp, dirs, catalog) = storage();
    let catalog = Arc::new(Mutex::new(catalog));
    let manager = Arc::new(ScanManager::new(
        config,
        dirs.clone(),
        Arc::clone(&catalog),
        events,
    ));
    (tmp, manager, dirs, catalog)
}

fn config(
    max_concurrent_scans: usize,
    global_worker_budget: usize,
    max_workers_per_scan: usize,
) -> ScanResourceConfig {
    ScanResourceConfig {
        max_concurrent_scans,
        global_worker_budget,
        max_workers_per_scan,
        batch_size: 100,
        queue_capacity_batches: 2,
        progress_interval_ms: 50,
        heartbeat_interval_ms: 1_000,
        ..ScanResourceConfig::default()
    }
}

fn start(
    manager: &Arc<ScanManager>,
    scanner: Arc<dyn Scanner>,
    display_name: &str,
    options: ScanOptions,
) -> AppResult<ScanSummary> {
    manager.start_scan(StartScan {
        target: target(),
        options,
        display_name: display_name.into(),
        scanner,
    })
}

/// A tiny tree with `files` files instead of the default 400.
fn spec_with_files(seed: u64, files: u64) -> FixtureSpec {
    FixtureSpec {
        files,
        ..FixtureSpec::tiny(seed)
    }
}

/// Replay the fixture into memory so every expectation is computed
/// independently of SQL.
fn expected(spec: &FixtureSpec) -> (FixtureManifest, CollectingSink) {
    let mut sink = CollectingSink::default();
    let manifest = generate(spec, &mut sink, 100, &ScanControl::new()).unwrap();
    (manifest, sink)
}

fn metadata(dirs: &AppDirs, scan_id: &ScanId) -> ScanMetadata {
    ScanDb::open_read_only(dirs.scan_db(scan_id).unwrap())
        .unwrap()
        .metadata()
        .unwrap()
}

fn node_count(dirs: &AppDirs, scan_id: &ScanId) -> i64 {
    count(dirs, scan_id, "SELECT COUNT(*) FROM nodes")
}

fn error_row_count(dirs: &AppDirs, scan_id: &ScanId) -> i64 {
    count(dirs, scan_id, "SELECT COUNT(*) FROM scan_errors")
}

fn count(dirs: &AppDirs, scan_id: &ScanId, sql: &str) -> i64 {
    let db = ScanDb::open_read_only(dirs.scan_db(scan_id).unwrap()).unwrap();
    let n = db.connection().query_row(sql, [], |r| r.get(0)).unwrap();
    n
}

fn catalog_row(catalog: &Arc<Mutex<CatalogDb>>, scan_id: &ScanId) -> CatalogScan {
    catalog
        .lock()
        .unwrap()
        .get_scan(scan_id)
        .unwrap()
        .expect("catalog row")
}

/// One record; id 1 is the root directory, everything else is a file below it.
fn record(id: i64) -> FileRecord {
    FileRecord {
        node_id: NodeId(id),
        parent_id: (id != 1).then_some(NodeId(1)),
        depth: u32::from(id != 1),
        name: format!("n{id}.dat"),
        display_path: format!("D:\\Data\\n{id}.dat"),
        object_type: if id == 1 {
            ObjectType::Directory
        } else {
            ObjectType::File
        },
        logical_size: 10,
        allocated_size: None,
        created_at: None,
        modified_at: None,
        attributes: None,
        reparse_tag: None,
        owner_sid: None,
        file_identity: None,
        hard_link_count: None,
    }
}

fn scan_error(i: usize) -> ScanErrorRecord {
    let denied = i.is_multiple_of(2);
    ScanErrorRecord {
        node_id: denied.then_some(NodeId(1)),
        path: format!("D:\\Data\\unreadable-{i}"),
        phase: "enumerate".into(),
        os_code: Some(if denied { 5 } else { 2 }),
        message: if denied {
            "Access is denied.".into()
        } else {
            "The system cannot find the file specified.".into()
        },
    }
}

fn run_generated_pipeline(
    spec: FixtureSpec,
    pipeline_config: PipelineConfig,
    writer: CountingWriter,
) -> (PipelineOutcome, CountingWriterView) {
    let mirror = Arc::new(Mutex::new(CountingWriterView::default()));
    let writer = CountingWriter {
        mirror: Some(Arc::clone(&mirror)),
        ..writer
    };
    let scanner: Arc<dyn Scanner> = Arc::new(MockScanner::generated(spec));
    let mut on_progress = |_: &ScanProgress| {};
    let mut on_finalizing = || {};
    let outcome = run_pipeline(PipelineRun {
        scanner,
        target: target(),
        options: ScanOptions::default(),
        writer: Box::new(writer),
        control: ScanControl::new(),
        pause: None,
        config: pipeline_config,
        progress: ProgressCell::new(ScanPhase::Queued),
        on_progress: &mut on_progress,
        on_finalizing: &mut on_finalizing,
        now_ms: || 7,
    });
    let view = mirror.lock().unwrap().clone();
    (outcome, view)
}

fn assert_completed(state: ScanState) {
    assert!(
        matches!(state, ScanState::Completed | ScanState::CompletedWithErrors),
        "expected a completed state, got {state:?}"
    );
}

// ---------------------------------------------------------------------------
// 1. Concurrency: independent databases
// ---------------------------------------------------------------------------

#[test]
fn three_concurrent_scans_complete_into_independent_databases() {
    let events = Arc::new(CollectingEvents::default());
    let (_tmp, manager, dirs, catalog) = manager(
        config(3, 6, 2),
        Arc::clone(&events) as Arc<dyn ScanEventSink>,
    );

    let specs = [
        FixtureSpec::tiny(101),
        FixtureSpec::tiny(202),
        FixtureSpec::tiny(303),
    ];
    let ids: Vec<ScanId> = specs
        .iter()
        .enumerate()
        .map(|(i, spec)| {
            start(
                &manager,
                Arc::new(MockScanner::generated(spec.clone())),
                &format!("scan {i}"),
                ScanOptions::default(),
            )
            .unwrap()
            .scan_id
        })
        .collect();

    // Distinct ids and distinct database files.
    let unique: HashSet<&ScanId> = ids.iter().collect();
    assert_eq!(unique.len(), 3, "scan ids must be distinct");
    let files: HashSet<std::path::PathBuf> =
        ids.iter().map(|id| dirs.scan_db(id).unwrap()).collect();
    assert_eq!(files.len(), 3, "each scan owns its own database file");

    for (id, spec) in ids.iter().zip(specs.iter()) {
        let state = manager.wait(id, WAIT).expect("scan finished");
        assert_completed(state);

        let (manifest, sink) = expected(spec);
        assert_eq!(node_count(&dirs, id), sink.records.len() as i64);
        assert_eq!(node_count(&dirs, id), spec.total_rows() as i64);
        assert_eq!(error_row_count(&dirs, id), manifest.error_count as i64);

        let meta = metadata(&dirs, id);
        assert_eq!(meta.file_count, manifest.file_count);
        assert_eq!(meta.folder_count, manifest.folder_count);
        assert_eq!(meta.logical_bytes, manifest.logical_bytes);
        assert_eq!(meta.error_count, manifest.error_count);
        assert!(meta.aggregates_ready);
        assert!(meta.state.is_terminal());
        assert!(dirs.scan_db(id).unwrap().is_file());

        let row = catalog_row(&catalog, id);
        assert_eq!(row.state, meta.state);
        assert_eq!(row.file_count, manifest.file_count);
        assert!(row.completed_at.is_some());
    }

    let summaries = manager.list_summaries().unwrap();
    assert_eq!(summaries.len(), 3);
    for summary in &summaries {
        assert!(
            summary.state.is_terminal(),
            "{:?} is not terminal",
            summary.state
        );
        assert!(summary.progress.is_none());
    }

    assert_eq!(manager.active_count(), 0);
    assert_eq!(
        manager.governor().snapshot().metadata_workers.available,
        manager.governor().snapshot().metadata_workers.capacity,
        "every worker permit was returned"
    );
    assert_eq!(manager.prune_finished(), 3);
    assert_eq!(manager.active_count(), 0);
    assert_eq!(
        manager.list_summaries().unwrap().len(),
        3,
        "catalog rows survive pruning of live sessions"
    );
}

// ---------------------------------------------------------------------------
// 2. Cancellation isolation
// ---------------------------------------------------------------------------

#[test]
fn cancelling_one_scan_does_not_affect_others() {
    let events = Arc::new(CollectingEvents::default());
    let (_tmp, manager, dirs, catalog) = manager(
        config(2, 4, 2),
        Arc::clone(&events) as Arc<dyn ScanEventSink>,
    );

    // Big enough that the cancellation below always lands mid-flight, and
    // big enough that the SQLite writer — not the generator — is the
    // bottleneck, which is what keeps the bounded channel saturated.
    let cancelled_spec = spec_with_files(11, 100_000);
    let survivor_spec = spec_with_files(22, 100_000);

    let cancelled = start(
        &manager,
        Arc::new(MockScanner::generated(cancelled_spec.clone())),
        "cancelled",
        ScanOptions::default(),
    )
    .unwrap()
    .scan_id;
    let survivor = start(
        &manager,
        Arc::new(MockScanner::generated(survivor_spec.clone())),
        "survivor",
        ScanOptions::default(),
    )
    .unwrap()
    .scan_id;

    // The partial-tree assertion further down needs at least one batch on
    // disk before the cancel lands. Wait for that, not for a fixed interval:
    // on a loaded runner 100 ms was not always enough for the first commit.
    assert!(
        wait_for(|| {
            let s = manager.snapshot(&cancelled).unwrap();
            s.state == ScanState::Running && s.progress.records_committed > 0
        }),
        "the scan must be live with a committed batch before it is cancelled"
    );
    assert_eq!(
        manager.cancel(&cancelled).unwrap(),
        ScanState::Cancelling,
        "cancel is observed while the scan is live"
    );

    assert_eq!(manager.wait(&cancelled, WAIT), Some(ScanState::Cancelled));
    let survivor_state = manager.wait(&survivor, WAIT).expect("survivor finished");
    assert_completed(survivor_state);

    // Cancelled scan: partial but finalized and queryable.
    let cancelled_rows = node_count(&dirs, &cancelled);
    assert!(
        cancelled_rows > 0 && cancelled_rows < cancelled_spec.total_rows() as i64,
        "expected a partial tree, got {cancelled_rows} of {}",
        cancelled_spec.total_rows()
    );
    let meta = metadata(&dirs, &cancelled);
    assert_eq!(meta.state, ScanState::Cancelled);
    assert!(meta.aggregates_ready);

    let row = catalog_row(&catalog, &cancelled);
    assert_eq!(row.state, ScanState::Cancelled);
    assert!(row.completed_at.is_some());

    let query = SqliteQueryService::new(dirs.clone());
    let summary = query.scope_summary(&cancelled, None).unwrap();
    assert!(!summary.partial, "a finalized scan is no longer partial");
    assert_eq!(
        summary.file_count + summary.folder_count,
        cancelled_rows as u64
    );

    // Survivor: untouched, full counts.
    let (manifest, sink) = expected(&survivor_spec);
    assert_eq!(node_count(&dirs, &survivor), sink.records.len() as i64);
    assert_eq!(
        node_count(&dirs, &survivor),
        survivor_spec.total_rows() as i64
    );
    let survivor_meta = metadata(&dirs, &survivor);
    assert_eq!(survivor_meta.file_count, manifest.file_count);
    assert_eq!(survivor_meta.folder_count, manifest.folder_count);
    assert_eq!(survivor_meta.error_count, manifest.error_count);

    // State event sequence for the cancelled scan.
    let states: Vec<ScanState> = events
        .for_scan(&cancelled)
        .into_iter()
        .filter(|e| e.kind == ScanEventKind::State)
        .map(|e| e.scan.state)
        .collect();
    let cancelling = states
        .iter()
        .position(|s| *s == ScanState::Cancelling)
        .expect("a Cancelling state event");
    let done = states
        .iter()
        .position(|s| *s == ScanState::Cancelled)
        .expect("a Cancelled state event");
    assert!(
        cancelling < done,
        "expected Cancelling before Cancelled, got {states:?}"
    );
    assert!(
        !events
            .for_scan(&survivor)
            .iter()
            .any(|e| matches!(e.scan.state, ScanState::Cancelling | ScanState::Cancelled)),
        "the survivor never saw a cancellation"
    );
}

// ---------------------------------------------------------------------------
// 3. Reads while a scan is running
// ---------------------------------------------------------------------------

#[test]
fn queries_are_served_while_a_scan_is_running() {
    let events = Arc::new(CollectingEvents::default());
    let (_tmp, manager, dirs, _catalog) = manager(
        config(1, 4, 2),
        Arc::clone(&events) as Arc<dyn ScanEventSink>,
    );

    // ~50 k rows at roughly 100 k rows/s in a debug build: comfortably long
    // enough to be observed, and writer-bound so the queue stays saturated.
    let spec = spec_with_files(7, 50_000);
    let scan_id = start(
        &manager,
        Arc::new(MockScanner::generated(spec)),
        "live",
        ScanOptions::default(),
    )
    .unwrap()
    .scan_id;

    let query = SqliteQueryService::new(dirs.clone());
    let deadline = Instant::now() + WAIT;
    let mut observed = None;
    while Instant::now() < deadline {
        let state = manager.snapshot(&scan_id).unwrap().state;
        if state == ScanState::Running {
            if let Ok(summary) = query.scope_summary(&scan_id, None) {
                if summary.file_count > 0 {
                    observed = Some(summary);
                    break;
                }
            }
        }
        if state.is_terminal() {
            break;
        }
        sleep(Duration::from_millis(5));
    }
    let observed = observed.expect("a partial summary while the scan was running");
    assert!(
        observed.partial,
        "a running scan must report partial results"
    );
    assert!(observed.file_count > 0);

    manager.cancel(&scan_id).unwrap();
    assert_eq!(manager.wait(&scan_id, WAIT), Some(ScanState::Cancelled));

    let final_summary = query.scope_summary(&scan_id, None).unwrap();
    assert!(
        !final_summary.partial,
        "after finalize the same service reports complete results"
    );
    assert!(final_summary.file_count >= observed.file_count);
}

// ---------------------------------------------------------------------------
// 4. Writer failure
// ---------------------------------------------------------------------------

#[test]
fn db_writer_failure_fails_the_scan_and_stops_the_scanner() {
    let events = Arc::new(CollectingEvents::default());
    let (_tmp, manager, dirs, catalog) = manager(
        config(1, 4, 2),
        Arc::clone(&events) as Arc<dyn ScanEventSink>,
    );

    // Ids 1..=100 repeated 50 times: the second batch violates the `nodes`
    // primary key, which is a real SQLite failure inside `ScanWriter`.
    let records: Vec<FileRecord> = (0..5_000).map(|i| record((i % 100) + 1)).collect();
    let scan_id = start(
        &manager,
        Arc::new(MockScanner::new(records, Vec::new())),
        "duplicate ids",
        ScanOptions::default(),
    )
    .unwrap()
    .scan_id;

    assert_eq!(manager.wait(&scan_id, WAIT), Some(ScanState::Failed));

    let snapshot = manager.snapshot(&scan_id).unwrap();
    let failure = snapshot.failure.as_ref().expect("a recorded failure");
    assert_eq!(failure.code, "SQLITE_FAILURE");
    assert!(
        snapshot.metrics.records_written < 5_000,
        "the scanner must stop once the writer fails, wrote {}",
        snapshot.metrics.records_written
    );
    assert!(snapshot.metrics.records_written > 0);

    let row = catalog_row(&catalog, &scan_id);
    assert_eq!(row.state, ScanState::Failed);
    assert_eq!(
        row.failure.as_ref().map(|f| f.code.as_str()),
        Some("SQLITE_FAILURE")
    );
    assert!(row.completed_at.is_some());

    assert_eq!(
        node_count(&dirs, &scan_id),
        snapshot.metrics.records_written as i64,
        "only the batches that committed are stored"
    );
    assert_eq!(manager.active_count(), 0);
    let workers = manager.governor().snapshot().metadata_workers;
    assert_eq!(workers.available, workers.capacity);
}

// ---------------------------------------------------------------------------
// 5. Scanner error stream
// ---------------------------------------------------------------------------

#[test]
fn scanner_error_stream_is_preserved() {
    let events = Arc::new(CollectingEvents::default());
    let (_tmp, manager, dirs, catalog) = manager(
        config(1, 4, 2),
        Arc::clone(&events) as Arc<dyn ScanEventSink>,
    );

    let records: Vec<FileRecord> = (1..=300).map(record).collect();
    let errors: Vec<ScanErrorRecord> = (0..250).map(scan_error).collect();
    let scan_id = start(
        &manager,
        Arc::new(MockScanner::new(records, errors)),
        "errors",
        ScanOptions::default(),
    )
    .unwrap()
    .scan_id;

    assert_eq!(
        manager.wait(&scan_id, WAIT),
        Some(ScanState::CompletedWithErrors)
    );

    assert_eq!(error_row_count(&dirs, &scan_id), 250);
    assert_eq!(node_count(&dirs, &scan_id), 300);
    let meta = metadata(&dirs, &scan_id);
    assert_eq!(meta.error_count, 250);
    assert_eq!(meta.file_count, 299);
    assert_eq!(meta.folder_count, 1);
    assert_eq!(catalog_row(&catalog, &scan_id).error_count, 250);

    let query = SqliteQueryService::new(dirs.clone());
    let page = query
        .scan_errors(
            &scan_id,
            PageRequest {
                offset: 0,
                limit: 1_000,
            },
        )
        .unwrap();
    assert_eq!(page.total, Some(250));
    assert_eq!(page.items.len(), 250);
    assert!(!page.partial);
    assert_eq!(
        page.items.iter().filter(|e| e.os_code == Some(5)).count(),
        125
    );
    assert_eq!(
        page.items.iter().filter(|e| e.os_code == Some(2)).count(),
        125
    );
    assert!(page.items.iter().all(|e| e.phase == "enumerate"));
}

// ---------------------------------------------------------------------------
// 6. Backpressure
// ---------------------------------------------------------------------------

#[test]
fn backpressure_bounds_queue_depth_and_memory() {
    let spec = spec_with_files(5, 20_000);
    let total = spec.total_rows();
    let (outcome, view) = run_generated_pipeline(
        spec,
        PipelineConfig {
            batch_size: 100,
            queue_capacity_batches: 4,
            progress_interval: Duration::from_millis(50),
            ..PipelineConfig::default()
        },
        CountingWriter {
            delay_per_batch: Duration::from_millis(3),
            ..Default::default()
        },
    );

    assert_completed(outcome.state);
    assert_eq!(outcome.metrics.records_written, total);
    assert_eq!(view.records, total);
    assert!(
        outcome.metrics.peak_queue_depth <= REPORTED_QUEUE_DEPTH_SLACK + 4,
        "queue occupancy must stay within its bound, got {:?}",
        outcome.metrics
    );
    assert!(
        outcome.metrics.backpressure_waits > 0,
        "a slow writer must push back on the scanner, got {:?}",
        outcome.metrics
    );
    assert_eq!(view.finalized, Some((outcome.state, 7)));
}

#[test]
fn queue_capacity_one_still_completes() {
    let spec = spec_with_files(6, 2_000);
    let total = spec.total_rows();
    let (outcome, view) = run_generated_pipeline(
        spec,
        PipelineConfig {
            batch_size: 100,
            queue_capacity_batches: 1,
            progress_interval: Duration::from_millis(50),
            ..PipelineConfig::default()
        },
        CountingWriter {
            delay_per_batch: Duration::from_millis(5),
            ..Default::default()
        },
    );

    assert_completed(outcome.state);
    assert_eq!(outcome.metrics.records_written, total);
    assert_eq!(view.records, total);
    assert!(
        outcome.metrics.peak_queue_depth <= REPORTED_QUEUE_DEPTH_SLACK + 1,
        "got {:?}",
        outcome.metrics
    );
    assert_eq!(view.finalized, Some((outcome.state, 7)));
}

// ---------------------------------------------------------------------------
// 7. Progress event throttling
// ---------------------------------------------------------------------------

#[test]
fn progress_events_are_throttled() {
    let events = Arc::new(CollectingEvents::default());
    let cfg = ScanResourceConfig {
        progress_interval_ms: 100,
        ..config(1, 4, 2)
    };
    let (_tmp, manager, _dirs, _catalog) =
        manager(cfg, Arc::clone(&events) as Arc<dyn ScanEventSink>);

    // ~100 k rows ≈ 1 s of enumeration, i.e. ten progress intervals' worth of
    // batch boundaries at a 100 ms interval.
    let spec = spec_with_files(9, 100_000);
    let started = Instant::now();
    let scan_id = start(
        &manager,
        Arc::new(MockScanner::generated(spec)),
        "throttled",
        ScanOptions::default(),
    )
    .unwrap()
    .scan_id;
    let state = manager.wait(&scan_id, WAIT).expect("scan finished");
    let elapsed_ms = started.elapsed().as_millis() as u64;
    assert_completed(state);
    assert!(
        elapsed_ms >= 600,
        "the scan must be long enough to observe throttling, took {elapsed_ms} ms"
    );

    let all = events.for_scan(&scan_id);
    let progress: Vec<_> = all
        .iter()
        .filter(|e| e.kind == ScanEventKind::Progress)
        .collect();
    let max = elapsed_ms / cfg.progress_interval_ms + 3;
    assert!(
        progress.len() as u64 <= max,
        "{} progress events in {elapsed_ms} ms exceeds the {max} allowed by a \
         {} ms interval",
        progress.len(),
        cfg.progress_interval_ms
    );
    assert!(
        progress.len() >= 2,
        "expected periodic progress, got {}",
        progress.len()
    );

    // Exactly one Queued state event, and it is the first event of all.
    let state_events: Vec<_> = all
        .iter()
        .filter(|e| e.kind == ScanEventKind::State)
        .collect();
    assert_eq!(
        state_events
            .iter()
            .filter(|e| e.scan.state == ScanState::Queued)
            .count(),
        1
    );
    assert_eq!(all[0].kind, ScanEventKind::State);
    assert_eq!(all[0].scan.state, ScanState::Queued);

    let last = all.last().expect("at least one event");
    assert_eq!(last.kind, ScanEventKind::State);
    assert!(last.scan.state.is_terminal());

    for event in &all {
        if event.scan.state.is_terminal() {
            assert!(
                event.scan.progress.is_none(),
                "terminal summaries carry no live progress"
            );
        } else {
            assert!(
                event.scan.progress.is_some(),
                "active summaries always carry progress"
            );
        }
    }

    let mut previous = 0;
    for event in &progress {
        let committed = event
            .scan
            .progress
            .as_ref()
            .expect("progress events are emitted while active")
            .records_committed;
        assert!(
            committed >= previous,
            "records_committed went backwards: {previous} -> {committed}"
        );
        previous = committed;
    }
    assert!(previous > 0);
}

// ---------------------------------------------------------------------------
// 8. Concurrency limit and worker-budget queueing
// ---------------------------------------------------------------------------

#[test]
fn concurrency_limit_and_budget_queueing() {
    // Long enough (~1 s) that the second scan is observably held back.
    let long_spec = spec_with_files(31, 100_000);

    // --- a single-slot manager queues the second scan and runs it after ----
    {
        let events = Arc::new(CollectingEvents::default());
        let (_tmp, manager, _dirs, _catalog) = manager(
            ScanResourceConfig {
                max_registered_scans: 2,
                ..config(1, 4, 2)
            },
            Arc::clone(&events) as Arc<dyn ScanEventSink>,
        );
        let first = start(
            &manager,
            Arc::new(MockScanner::generated(long_spec.clone())),
            "first",
            ScanOptions::default(),
        )
        .unwrap()
        .scan_id;
        let second = start(
            &manager,
            Arc::new(MockScanner::generated(FixtureSpec::tiny(1))),
            "second",
            ScanOptions::default(),
        )
        .unwrap()
        .scan_id;
        assert_eq!(manager.snapshot(&second).unwrap().state, ScanState::Queued);
        assert_eq!(
            manager.governor().running_scans(),
            1,
            "one slot, one runner"
        );

        // A third one exceeds the registered-scan cap and is refused outright
        // rather than growing the backlog.
        let err = start(
            &manager,
            Arc::new(MockScanner::generated(FixtureSpec::tiny(2))),
            "third",
            ScanOptions::default(),
        )
        .unwrap_err();
        assert_eq!(err.code, "SCAN_LIMIT_REACHED");
        assert!(err.retryable, "the caller may retry once a slot frees");
        assert_eq!(manager.list_summaries().unwrap().len(), 2);

        manager.cancel(&first).unwrap();
        assert_eq!(manager.wait(&first, WAIT), Some(ScanState::Cancelled));
        assert_completed(manager.wait(&second, WAIT).expect("second ran after"));
    }

    // --- the global budget is shared fairly, never monopolised -------------
    {
        // Two permits, two slots: each running scan is guaranteed one worker
        // even though both asked for two.
        let events = Arc::new(CollectingEvents::default());
        let (_tmp, manager, _dirs, _catalog) = manager(
            config(3, 2, 2),
            Arc::clone(&events) as Arc<dyn ScanEventSink>,
        );
        assert_eq!(
            manager.config().max_concurrent_scans,
            2,
            "concurrency is clamped to the worker budget so nothing starves"
        );
        let options = ScanOptions {
            worker_budget: 2,
            ..ScanOptions::default()
        };
        let first = start(
            &manager,
            Arc::new(MockScanner::generated(long_spec.clone())),
            "budget holder",
            options.clone(),
        )
        .unwrap()
        .scan_id;
        let second = start(
            &manager,
            Arc::new(MockScanner::generated(long_spec.clone())),
            "budget sharer",
            options,
        )
        .unwrap()
        .scan_id;

        assert!(
            wait_for(|| {
                manager.snapshot(&first).unwrap().state == ScanState::Running
                    && manager.snapshot(&second).unwrap().state == ScanState::Running
            }),
            "both scans must make progress simultaneously"
        );
        let a = manager.snapshot(&first).unwrap();
        let b = manager.snapshot(&second).unwrap();
        assert_eq!(a.workers, 1, "no scan takes more than its fair share");
        assert_eq!(b.workers, 1);
        assert_eq!(a.requested_workers, 2);
        let workers = manager.governor().snapshot().metadata_workers;
        assert_eq!(workers.in_use, 2);
        assert_eq!(workers.available, 0, "the budget is never over-committed");

        manager.cancel(&first).unwrap();
        manager.cancel(&second).unwrap();
        assert_eq!(manager.wait(&first, WAIT), Some(ScanState::Cancelled));
        assert_eq!(manager.wait(&second, WAIT), Some(ScanState::Cancelled));
        let workers = manager.governor().snapshot().metadata_workers;
        assert_eq!(workers.available, workers.capacity);
        assert_eq!(manager.active_count(), 0);
    }

    // --- cancelling a queued scan finalizes an empty, inspectable database --
    {
        // One slot only, so the second scan is still waiting for admission.
        let events = Arc::new(CollectingEvents::default());
        let (_tmp, manager, dirs, catalog) = manager(
            config(1, 2, 2),
            Arc::clone(&events) as Arc<dyn ScanEventSink>,
        );
        let options = ScanOptions {
            worker_budget: 2,
            ..ScanOptions::default()
        };
        let holder = start(
            &manager,
            Arc::new(MockScanner::generated(long_spec)),
            "budget holder",
            options.clone(),
        )
        .unwrap()
        .scan_id;
        let queued = start(
            &manager,
            Arc::new(MockScanner::generated(FixtureSpec::tiny(33))),
            "queued",
            options,
        )
        .unwrap()
        .scan_id;

        // The holder must actually own the only slot before "still queued" means
        // anything; until it is Running the second scan is queued trivially.
        assert!(wait_for(
            || manager.snapshot(&holder).unwrap().state == ScanState::Running
        ));
        assert_eq!(manager.snapshot(&queued).unwrap().state, ScanState::Queued);
        manager.cancel(&queued).unwrap();
        assert_eq!(manager.wait(&queued, WAIT), Some(ScanState::Cancelled));

        let meta = metadata(&dirs, &queued);
        assert_eq!(meta.state, ScanState::Cancelled);
        assert!(
            meta.aggregates_ready,
            "the empty database is still finalized"
        );
        assert_eq!(node_count(&dirs, &queued), 0);
        assert_eq!(catalog_row(&catalog, &queued).state, ScanState::Cancelled);

        manager.cancel(&holder).unwrap();
        assert_eq!(manager.wait(&holder, WAIT), Some(ScanState::Cancelled));
    }
}

// ---------------------------------------------------------------------------
// 9. Restart recovery
// ---------------------------------------------------------------------------

/// Write a partial database and drop the writer *without* finalizing, which is
/// what a crash or a forced exit leaves behind.
fn write_interrupted_db(dirs: &AppDirs, scan_id: &ScanId, spec: &FixtureSpec) -> FixtureManifest {
    let db = ScanDb::create(dirs.scan_db(scan_id).unwrap(), &new_scan(scan_id, spec)).unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    let manifest = generate(spec, &mut writer, 100, &ScanControl::new()).unwrap();
    drop(writer);
    manifest
}

fn new_scan(scan_id: &ScanId, spec: &FixtureSpec) -> NewScan {
    NewScan {
        scan_id: scan_id.clone(),
        root_display_path: spec.root_display_path.clone(),
        root_internal_path: format!("\\\\?\\{}", spec.root_display_path),
        target_kind: TargetKind::LocalFolder,
        profile: ScanProfile::Standard,
        started_at: 1_000,
        filesystem_type: Some("NTFS".into()),
        volume_identity: None,
    }
}

fn running_row(scan_id: &ScanId, started_at: i64, state: ScanState) -> CatalogScan {
    CatalogScan {
        scan_id: scan_id.clone(),
        display_name: format!("scan {scan_id}"),
        display_path: "D:\\Data".into(),
        target_kind: TargetKind::LocalFolder,
        profile: ScanProfile::Standard,
        source: ScanSource::Local,
        state,
        started_at,
        completed_at: None,
        file_count: 0,
        folder_count: 0,
        logical_bytes: 0,
        allocated_bytes: None,
        error_count: 0,
        db_file: format!("scans/{}.db", scan_id.as_str()),
        phase: Some(ScanPhase::Enumerating),
        heartbeat_at: Some(started_at),
        paused_ms: 0,
        failure: None,
        stale_at: None,
    }
}

#[test]
fn restart_recovery_labels_incomplete_databases() {
    let (_tmp, dirs, catalog) = storage();
    let spec = FixtureSpec::tiny(77);

    // (a) interrupted, known to the catalog.
    let interrupted = ScanId::new("scan-interrupted");
    let manifest = write_interrupted_db(&dirs, &interrupted, &spec);
    catalog
        .upsert_scan(&running_row(&interrupted, 400, ScanState::Running))
        .unwrap();

    // (b) orphan database: interrupted, no catalog row.
    let orphan = ScanId::new("scan-orphan");
    write_interrupted_db(&dirs, &orphan, &spec);

    // (c) catalog row whose database no longer exists.
    let missing = ScanId::new("scan-missing");
    catalog
        .upsert_scan(&running_row(&missing, 300, ScanState::Running))
        .unwrap();

    // (d) completed scan: must be left alone.
    let completed = ScanId::new("scan-completed");
    let db = ScanDb::create(
        dirs.scan_db(&completed).unwrap(),
        &new_scan(&completed, &spec),
    )
    .unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    generate(&spec, &mut writer, 100, &ScanControl::new()).unwrap();
    writer.finalize(ScanState::Completed, 2_000).unwrap();
    let mut completed_row = running_row(&completed, 200, ScanState::Completed);
    completed_row.completed_at = Some(2_000);
    completed_row.file_count = manifest.file_count;
    catalog.upsert_scan(&completed_row).unwrap();

    // (e) still owned by a live session: skipped entirely.
    let live = ScanId::new("scan-live");
    write_interrupted_db(&dirs, &live, &spec);
    catalog
        .upsert_scan(&running_row(&live, 100, ScanState::Running))
        .unwrap();

    let skip: HashSet<ScanId> = [live.clone()].into_iter().collect();
    let recovered = recover_incomplete_scans(&dirs, &catalog, &skip, 9_000).unwrap();

    let find = |id: &ScanId| {
        recovered
            .iter()
            .find(|r| &r.scan_id == id)
            .unwrap_or_else(|| panic!("{id} missing from the recovery report"))
    };

    let a = find(&interrupted);
    assert_eq!(a.previous_state, ScanState::Running);
    assert_eq!(a.state, ScanState::Failed);
    assert!(!a.orphan && !a.db_missing);
    assert_eq!(
        a.failure.as_ref().map(|f| f.code.as_str()),
        Some("SCAN_INTERRUPTED")
    );

    let b = find(&orphan);
    assert!(b.orphan && !b.db_missing);
    assert_eq!(b.previous_state, ScanState::Running);
    assert_eq!(b.state, ScanState::Failed);
    assert_eq!(
        b.failure.as_ref().map(|f| f.code.as_str()),
        Some("SCAN_INTERRUPTED")
    );

    let c = find(&missing);
    assert!(c.db_missing && !c.orphan);
    assert_eq!(c.state, ScanState::Failed);
    assert_eq!(
        c.failure.as_ref().map(|f| f.code.as_str()),
        Some("SCAN_DB_MISSING")
    );

    assert!(
        !recovered.iter().any(|r| r.scan_id == completed),
        "a finished scan is not touched by recovery"
    );
    assert!(
        !recovered.iter().any(|r| r.scan_id == live),
        "ids in the skip set are left to their live session"
    );
    assert_eq!(recovered.len(), 3);

    // Catalog reflects the labelling; untouched scans keep their state.
    for id in [&interrupted, &orphan, &missing] {
        let row = catalog.get_scan(id).unwrap().expect("catalog row");
        assert_eq!(row.state, ScanState::Failed, "{id}");
        assert!(row.failure.is_some(), "{id}");
        assert!(row.completed_at.is_some(), "{id}");
    }
    assert_eq!(
        catalog.get_scan(&completed).unwrap().unwrap().state,
        ScanState::Completed
    );
    assert_eq!(
        catalog.get_scan(&live).unwrap().unwrap().state,
        ScanState::Running
    );

    // Recovered databases were finalized, so they are fully queryable.
    let query = SqliteQueryService::new(dirs.clone());
    for id in [&interrupted, &orphan] {
        let meta = metadata(&dirs, id);
        assert_eq!(meta.state, ScanState::Failed, "{id}");
        assert!(meta.aggregates_ready, "{id}");

        let summary = query.scope_summary(id, None).unwrap();
        assert!(!summary.partial, "{id} is no longer partial");
        assert_eq!(summary.file_count, manifest.file_count, "{id}");
        assert_eq!(summary.folder_count, manifest.folder_count, "{id}");
        assert_eq!(summary.error_count, manifest.error_count, "{id}");

        let children = query
            .list_children(
                id,
                None,
                SortSpec::default(),
                PageRequest {
                    offset: 0,
                    limit: 50,
                },
            )
            .unwrap();
        assert_eq!(children.total, Some(1), "{id} has a single root");
        assert_eq!(children.items.len(), 1, "{id}");
        assert!(!children.partial, "{id}");
        let root = &children.items[0].node;
        assert_eq!(root.node_id, NodeId(1));
        let stats = children.items[0].stats.expect("root rollup");
        assert_eq!(stats.file_count, manifest.file_count, "{id}");
    }

    // The catalog rows now carry the counters read back from the databases.
    let row = catalog.get_scan(&interrupted).unwrap().unwrap();
    assert_eq!(row.file_count, manifest.file_count);
    assert_eq!(row.folder_count, manifest.folder_count);
    assert_eq!(row.error_count, manifest.error_count);
}

// ---------------------------------------------------------------------------
// 10. Multi-million-record streaming (manual)
// ---------------------------------------------------------------------------

/// Streams a 2,000,001-row synthetic tree through the pipeline with an
/// in-memory counting writer (no SQLite) to show that memory stays flat: the
/// only bound is `queue_capacity_batches × batch_size` records in flight.
///
/// Seed and batch size come from `fixtures::bench`, so the tree streamed here is
/// byte-for-byte the tree the query benchmarks measure — previously this used
/// seed 1 and the query benchmarks used 2026 and 7, so "the 2M fixture" meant
/// three different trees. Nothing here touches SQLite, so there is no shared
/// database file, only a shared definition of the data.
///
/// Ignored by default. Run manually, **in release**:
///
/// ```text
/// cargo test --release --test scan_pipeline -- --ignored --nocapture
/// ```
#[test]
#[ignore = "2M-row benchmark; run manually with --release --ignored"]
fn two_million_record_mock_scan_streams_with_flat_memory() {
    use omnispace_lib::fixtures::bench;

    bench::assert_release_build();
    let spec = FixtureSpec::large(bench::BENCH_SEED);
    let total = spec.total_rows();
    assert_eq!(total, 2_000_001);
    let started = Instant::now();
    let (outcome, view) = run_generated_pipeline(
        spec,
        PipelineConfig {
            batch_size: bench::BENCH_BATCH_SIZE,
            queue_capacity_batches: 8,
            progress_interval: Duration::from_millis(250),
            ..PipelineConfig::default()
        },
        CountingWriter::default(),
    );

    let elapsed = started.elapsed();

    assert_completed(outcome.state);
    assert_eq!(outcome.metrics.records_written, total);
    assert_eq!(view.records, total);
    assert!(
        outcome.metrics.peak_queue_depth <= REPORTED_QUEUE_DEPTH_SLACK + 8,
        "got {:?}",
        outcome.metrics
    );

    // Printed, never asserted: absolute speed assertions are brittle across
    // machines and CI runners (TEST_STRATEGY.md §5). The bound that *is*
    // asserted is the queue depth above — that is the memory claim.
    let secs = elapsed.as_secs_f64();
    println!(
        "streamed {total} records in {secs:.1}s = {:.0} records/s (batch {}, seed {})",
        total as f64 / secs,
        bench::BENCH_BATCH_SIZE,
        bench::BENCH_SEED
    );
    match bench::rss_bytes() {
        Some(bytes) => println!(
            "peak-ish process RSS after streaming: {:.1} MiB",
            bytes as f64 / 1_048_576.0
        ),
        None => println!("process RSS: not measured on this platform"),
    }
}
