//! Bounded producer → batch-writer pipeline (ARCHITECTURE.md §6).
//!
//! ```text
//! scanner thread ──ChannelSink──▶ sync_channel(queue_capacity) ──▶ writer loop
//!                                                                    ├─ PipelineWriter (SQLite)
//!                                                                    ├─ ProgressCell (live counters)
//!                                                                    └─ throttled progress callback
//! ```
//!
//! Memory is bounded by `queue_capacity_batches × batch_size` records per scan:
//! when the writer is saturated the scanner blocks in `send` (backpressure).
//! Nothing here retains records after they are written. Cancellation is
//! observed by the scanner at batch boundaries; the writer always drains what
//! is already queued so partial results are persisted, then finalizes.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::domain::{
    CancellationToken, FileRecord, ScanErrorRecord, ScanOptions, ScanPhase, ScanProgress,
    ScanState, ScanTarget,
};
use crate::error::{AppError, AppResult, ErrorCategory};

use super::traits::{ScanFailure, ScanOutcome, ScanSink, Scanner};

// ---------------------------------------------------------------------------
// Configuration and metrics
// ---------------------------------------------------------------------------

/// Bounds for one pipeline run (derived from `ScanResourceConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PipelineConfig {
    pub batch_size: usize,
    pub queue_capacity_batches: usize,
    pub progress_interval: Duration,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            batch_size: 2_000,
            queue_capacity_batches: 8,
            progress_interval: Duration::from_millis(250),
        }
    }
}

/// Observable behaviour of a run; exposed in session snapshots and asserted
/// by tests (TEST_STRATEGY.md §5 "peak bounded-channel occupancy").
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineMetrics {
    pub batches_written: u64,
    pub records_written: u64,
    pub errors_written: u64,
    /// Highest number of messages queued between scanner and writer, counting
    /// the one being handed over: never exceeds `queue_capacity_batches + 1`.
    pub peak_queue_depth: usize,
    /// Times the scanner found the queue full and had to block.
    pub backpressure_waits: u64,
    pub progress_events: u64,
}

// ---------------------------------------------------------------------------
// Live progress shared between the writer loop and session snapshots
// ---------------------------------------------------------------------------

/// Latest progress for a scan; written by the pipeline, read by snapshots.
#[derive(Debug)]
pub struct ProgressCell(Mutex<ScanProgress>);

impl ProgressCell {
    pub fn new(phase: ScanPhase) -> Arc<Self> {
        Arc::new(Self(Mutex::new(ScanProgress {
            phase,
            files_seen: 0,
            folders_seen: 0,
            logical_bytes: 0,
            allocated_bytes: 0,
            records_committed: 0,
            errors: 0,
            enriched_nodes: 0,
            current_path: None,
        })))
    }

    pub fn snapshot(&self) -> ScanProgress {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut ScanProgress)) {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner));
    }
}

// ---------------------------------------------------------------------------
// Writer abstraction (SQLite in production, fakes in tests)
// ---------------------------------------------------------------------------

/// Destination of the pipeline. `ScanWriter` implements it; tests inject
/// failing/slow writers to exercise error and backpressure paths.
pub trait PipelineWriter: Send {
    fn write_records(&mut self, batch: &[FileRecord]) -> AppResult<()>;
    fn write_errors(&mut self, errors: &[ScanErrorRecord]) -> AppResult<()>;
    /// Persist the terminal state and build aggregates. Consumes the writer.
    fn finalize(self: Box<Self>, state: ScanState, completed_at: i64) -> AppResult<()>;
}

// ---------------------------------------------------------------------------
// Channel sink (scanner side)
// ---------------------------------------------------------------------------

enum Message {
    Records(Vec<FileRecord>),
    Error(ScanErrorRecord),
}

/// Occupancy accounting for the channel. The producer counts a message from
/// the moment it commits to sending (before the handoff) and the consumer
/// uncounts after `recv`, so the two updates never pair up exactly: the
/// counter is signed (transient negatives are fine) and `peak` may legitimately
/// read `capacity + 2` (queued messages, the one being handed over, and the
/// one already received but not yet uncounted).
#[derive(Debug, Default)]
struct QueueStats {
    depth: AtomicIsize,
    peak: AtomicUsize,
    waits: AtomicUsize,
}

impl QueueStats {
    fn enqueuing(&self) {
        let depth = self.depth.fetch_add(1, Ordering::SeqCst) + 1;
        if depth > 0 {
            self.peak.fetch_max(depth as usize, Ordering::SeqCst);
        }
    }
    fn dequeued(&self) {
        self.depth.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `ScanSink` that forwards batches/errors into the bounded channel and
/// mirrors "seen" counters into the shared progress cell (no queue slot).
struct ChannelSink {
    tx: SyncSender<Message>,
    stats: Arc<QueueStats>,
    progress: Arc<ProgressCell>,
}

impl ChannelSink {
    fn send(&self, message: Message) -> Result<(), AppError> {
        self.stats.enqueuing();
        let result = match self.tx.try_send(message) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(message)) => {
                self.stats.waits.fetch_add(1, Ordering::SeqCst);
                self.tx.send(message).map_err(|_| writer_stopped())
            }
            Err(TrySendError::Disconnected(_)) => Err(writer_stopped()),
        };
        if result.is_err() {
            self.stats.dequeued();
        }
        result
    }
}

fn writer_stopped() -> AppError {
    AppError::new(
        ErrorCategory::Database,
        "SCAN_WRITER_STOPPED",
        "The scan writer stopped accepting data",
    )
}

impl ScanSink for ChannelSink {
    fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), AppError> {
        if batch.is_empty() {
            return Ok(());
        }
        self.send(Message::Records(batch))
    }

    fn error(&mut self, error: ScanErrorRecord) -> Result<(), AppError> {
        self.send(Message::Error(error))
    }

    fn progress(&mut self, progress: ScanProgress) -> Result<(), AppError> {
        self.progress.update(|p| {
            p.files_seen = progress.files_seen;
            p.folders_seen = progress.folders_seen;
            p.logical_bytes = progress.logical_bytes;
            p.allocated_bytes = progress.allocated_bytes;
            p.current_path = progress.current_path;
        });
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Pipeline run
// ---------------------------------------------------------------------------

/// Result of one run. `state` is always terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineOutcome {
    pub state: ScanState,
    pub failure: Option<AppError>,
    pub metrics: PipelineMetrics,
    /// Present when the scanner ran to completion (even if the writer failed).
    pub scanner_outcome: Option<ScanOutcome>,
}

/// Inputs for [`run_pipeline`].
pub struct PipelineRun<'a> {
    pub scanner: Arc<dyn Scanner>,
    pub target: ScanTarget,
    pub options: ScanOptions,
    pub writer: Box<dyn PipelineWriter>,
    pub cancellation: CancellationToken,
    pub config: PipelineConfig,
    pub progress: Arc<ProgressCell>,
    /// Throttled progress callback (session emits Tauri events from it).
    pub on_progress: &'a mut dyn FnMut(&ScanProgress),
    /// Called once, right before finalize (session emits a state event).
    pub on_finalizing: &'a mut dyn FnMut(),
    /// Clock for `completed_at`.
    pub now_ms: fn() -> i64,
}

/// Run the scanner on a dedicated thread and the writer loop on the calling
/// thread. Exactly one extra thread is created per run.
pub fn run_pipeline(run: PipelineRun<'_>) -> PipelineOutcome {
    let PipelineRun {
        scanner,
        target,
        mut options,
        mut writer,
        cancellation,
        config,
        progress,
        on_progress,
        on_finalizing,
        now_ms,
    } = run;
    options.batch_size = config.batch_size.max(1);

    let (tx, rx) = sync_channel::<Message>(config.queue_capacity_batches.max(1));
    let stats = Arc::new(QueueStats::default());
    let mut sink = ChannelSink {
        tx,
        stats: Arc::clone(&stats),
        progress: Arc::clone(&progress),
    };
    progress.update(|p| p.phase = ScanPhase::Enumerating);

    let producer = {
        let scanner = Arc::clone(&scanner);
        let cancellation = cancellation.clone();
        thread::Builder::new()
            .name("omnispace-scan-enumerate".into())
            .spawn(move || {
                catch_unwind(AssertUnwindSafe(|| {
                    scanner.scan(&target, &options, &mut sink, &cancellation)
                }))
                .unwrap_or_else(|_| {
                    Err(ScanFailure::Internal(AppError::internal(
                        "SCAN_PANIC",
                        "The scanner stopped unexpectedly",
                    )))
                })
            })
    };
    let producer = match producer {
        Ok(handle) => handle,
        Err(err) => {
            let failure = AppError::from(err);
            let mut metrics = PipelineMetrics::default();
            return finish(
                writer,
                ScanState::Failed,
                Some(failure),
                &mut metrics,
                None,
                &progress,
                on_finalizing,
                now_ms,
            );
        }
    };

    let mut metrics = PipelineMetrics::default();
    let mut writer_failure: Option<AppError> = None;
    let mut last_emit: Option<Instant> = None;
    let mut error_buf: Vec<ScanErrorRecord> = Vec::new();

    let mut publish = |metrics: &mut PipelineMetrics, force: bool| {
        let due = last_emit.is_none_or(|t| t.elapsed() >= config.progress_interval);
        if force || due {
            let snapshot = progress.snapshot();
            on_progress(&snapshot);
            metrics.progress_events += 1;
            last_emit = Some(Instant::now());
        }
    };

    'drain: while let Ok(first) = rx.recv() {
        stats.dequeued();
        let result = match first {
            Message::Records(batch) => {
                let n = batch.len() as u64;
                let r = writer.write_records(&batch);
                if r.is_ok() {
                    metrics.batches_written += 1;
                    metrics.records_written += n;
                    progress.update(|p| p.records_committed += n);
                }
                r
            }
            Message::Error(error) => {
                // Coalesce consecutive errors into one transaction.
                error_buf.clear();
                error_buf.push(error);
                loop {
                    match rx.try_recv() {
                        Ok(Message::Error(e)) if error_buf.len() < config.batch_size => {
                            stats.dequeued();
                            error_buf.push(e);
                        }
                        Ok(Message::Error(e)) => {
                            // Buffer full: write what we have, keep this one.
                            stats.dequeued();
                            let r = write_errors(&mut *writer, &error_buf, &mut metrics, &progress);
                            error_buf.clear();
                            error_buf.push(e);
                            if r.is_err() {
                                break r;
                            }
                        }
                        Ok(Message::Records(batch)) => {
                            stats.dequeued();
                            let r = write_errors(&mut *writer, &error_buf, &mut metrics, &progress);
                            error_buf.clear();
                            if let Err(e) = r {
                                break Err(e);
                            }
                            let n = batch.len() as u64;
                            let r = writer.write_records(&batch);
                            if r.is_ok() {
                                metrics.batches_written += 1;
                                metrics.records_written += n;
                                progress.update(|p| p.records_committed += n);
                            }
                            break r;
                        }
                        Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => {
                            let r = write_errors(&mut *writer, &error_buf, &mut metrics, &progress);
                            error_buf.clear();
                            break r;
                        }
                    }
                }
            }
        };
        if let Err(err) = result {
            writer_failure = Some(err);
            break 'drain;
        }
        publish(&mut metrics, false);
    }
    // Dropping the receiver makes any further `send` fail so a still-running
    // scanner stops at its next batch boundary with `ScanFailure::Sink`.
    drop(rx);

    let scanner_result = producer.join().unwrap_or_else(|_| {
        Err(ScanFailure::Internal(AppError::internal(
            "SCAN_PANIC",
            "The scanner stopped unexpectedly",
        )))
    });
    metrics.peak_queue_depth = stats.peak.load(Ordering::SeqCst);
    metrics.backpressure_waits = stats.waits.load(Ordering::SeqCst) as u64;

    let (state, failure, outcome) = match (writer_failure, scanner_result) {
        (Some(err), r) => (ScanState::Failed, Some(err), r.ok()),
        (None, Ok(outcome)) => {
            let state = if metrics.errors_written > 0 || outcome.errors > 0 {
                ScanState::CompletedWithErrors
            } else {
                ScanState::Completed
            };
            (state, None, Some(outcome))
        }
        (None, Err(ScanFailure::Cancelled)) => (ScanState::Cancelled, None, None),
        (None, Err(failure)) => (ScanState::Failed, Some(AppError::from(failure)), None),
    };

    publish(&mut metrics, true);
    finish(
        writer,
        state,
        failure,
        &mut metrics,
        outcome,
        &progress,
        on_finalizing,
        now_ms,
    )
}

fn write_errors(
    writer: &mut dyn PipelineWriter,
    errors: &[ScanErrorRecord],
    metrics: &mut PipelineMetrics,
    progress: &ProgressCell,
) -> AppResult<()> {
    if errors.is_empty() {
        return Ok(());
    }
    writer.write_errors(errors)?;
    let n = errors.len() as u64;
    metrics.errors_written += n;
    progress.update(|p| p.errors += n);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn finish(
    writer: Box<dyn PipelineWriter>,
    state: ScanState,
    failure: Option<AppError>,
    metrics: &mut PipelineMetrics,
    scanner_outcome: Option<ScanOutcome>,
    progress: &ProgressCell,
    on_finalizing: &mut dyn FnMut(),
    now_ms: fn() -> i64,
) -> PipelineOutcome {
    progress.update(|p| p.phase = ScanPhase::Finalizing);
    on_finalizing();
    let (state, failure) = match writer.finalize(state, now_ms()) {
        Ok(()) => (state, failure),
        // A failed finalize must not hide the original failure; keep the
        // first error and attach the finalize error as detail.
        Err(fin) => (
            ScanState::Failed,
            Some(match failure {
                Some(orig) => orig.with_details(format!("finalize also failed: {fin}")),
                None => fin,
            }),
        ),
    };
    PipelineOutcome {
        state,
        failure,
        metrics: *metrics,
        scanner_outcome,
    }
}

// ---------------------------------------------------------------------------
// Test doubles shared with integration tests
// ---------------------------------------------------------------------------

/// In-memory `PipelineWriter` that counts instead of storing rows and can be
/// told to fail after N batches or to sleep per batch (backpressure tests).
#[derive(Debug, Default)]
pub struct CountingWriter {
    pub records: u64,
    pub errors: u64,
    pub batches: u64,
    pub finalized: Option<(ScanState, i64)>,
    pub fail_after_batches: Option<u64>,
    pub delay_per_batch: Duration,
    /// Shared view for tests that need to inspect the writer after the run.
    pub mirror: Option<Arc<Mutex<CountingWriterView>>>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CountingWriterView {
    pub records: u64,
    pub errors: u64,
    pub batches: u64,
    pub finalized: Option<(ScanState, i64)>,
}

impl CountingWriter {
    fn sync(&self) {
        if let Some(m) = &self.mirror {
            let mut v = m.lock().unwrap_or_else(PoisonError::into_inner);
            v.records = self.records;
            v.errors = self.errors;
            v.batches = self.batches;
            v.finalized = self.finalized;
        }
    }
}

impl PipelineWriter for CountingWriter {
    fn write_records(&mut self, batch: &[FileRecord]) -> AppResult<()> {
        if let Some(limit) = self.fail_after_batches {
            if self.batches >= limit {
                return Err(AppError::database(
                    "TEST_WRITER_FAILURE",
                    "injected writer failure",
                ));
            }
        }
        if !self.delay_per_batch.is_zero() {
            thread::sleep(self.delay_per_batch);
        }
        self.batches += 1;
        self.records += batch.len() as u64;
        self.sync();
        Ok(())
    }

    fn write_errors(&mut self, errors: &[ScanErrorRecord]) -> AppResult<()> {
        self.errors += errors.len() as u64;
        self.sync();
        Ok(())
    }

    fn finalize(mut self: Box<Self>, state: ScanState, completed_at: i64) -> AppResult<()> {
        self.finalized = Some((state, completed_at));
        self.sync();
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::domain::{NodeId, ObjectType, ScanProfile, TargetKind};
    use crate::scan::MockScanner;

    fn target() -> ScanTarget {
        ScanTarget {
            display_path: "C:\\root".into(),
            internal_path: "\\\\?\\C:\\root".into(),
            target_kind: TargetKind::LocalFolder,
            scan_profile: ScanProfile::Standard,
        }
    }

    fn records(n: i64) -> Vec<FileRecord> {
        (1..=n)
            .map(|id| FileRecord {
                node_id: NodeId(id),
                parent_id: (id != 1).then_some(NodeId(1)),
                depth: u32::from(id != 1),
                name: format!("n{id}"),
                display_path: format!("C:\\root\\n{id}"),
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
            })
            .collect()
    }

    fn run(
        scanner: Arc<dyn Scanner>,
        writer: CountingWriter,
        config: PipelineConfig,
        token: CancellationToken,
    ) -> (PipelineOutcome, CountingWriterView, Vec<ScanProgress>) {
        let mirror = Arc::new(Mutex::new(CountingWriterView::default()));
        let writer = CountingWriter {
            mirror: Some(Arc::clone(&mirror)),
            ..writer
        };
        let mut events = Vec::new();
        let mut finalizing = || {};
        let outcome = run_pipeline(PipelineRun {
            scanner,
            target: target(),
            options: ScanOptions::default(),
            writer: Box::new(writer),
            cancellation: token,
            config,
            progress: ProgressCell::new(ScanPhase::Queued),
            on_progress: &mut |p| events.push(p.clone()),
            on_finalizing: &mut finalizing,
            now_ms: || 42,
        });
        let view = mirror.lock().unwrap().clone();
        (outcome, view, events)
    }

    #[test]
    fn writes_everything_and_finalizes_completed() {
        let scanner = Arc::new(MockScanner::new(records(25), vec![]));
        let cfg = PipelineConfig {
            batch_size: 10,
            queue_capacity_batches: 2,
            progress_interval: Duration::from_secs(10),
        };
        let (out, view, events) = run(
            scanner,
            CountingWriter::default(),
            cfg,
            CancellationToken::new(),
        );
        assert_eq!(out.state, ScanState::Completed);
        assert_eq!(view.records, 25);
        assert_eq!(view.batches, 3);
        assert_eq!(view.finalized, Some((ScanState::Completed, 42)));
        assert_eq!(out.metrics.records_written, 25);
        assert!(out.metrics.peak_queue_depth <= 4, "{:?}", out.metrics);
        // Throttled: with a 10 s interval only the first batch and the forced
        // final publish fire.
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].records_committed, 10);
        assert_eq!(events[1].records_committed, 25);
        assert_eq!(events[1].phase, ScanPhase::Enumerating);
    }

    #[test]
    fn writer_failure_stops_the_scanner_and_reports_failed() {
        let scanner = Arc::new(MockScanner::new(records(1_000), vec![]));
        let cfg = PipelineConfig {
            batch_size: 10,
            queue_capacity_batches: 2,
            progress_interval: Duration::from_millis(1),
        };
        let writer = CountingWriter {
            fail_after_batches: Some(3),
            ..Default::default()
        };
        let (out, view, _) = run(scanner, writer, cfg, CancellationToken::new());
        assert_eq!(out.state, ScanState::Failed);
        assert_eq!(out.failure.as_ref().unwrap().code, "TEST_WRITER_FAILURE");
        assert_eq!(view.batches, 3);
        assert_eq!(view.finalized, Some((ScanState::Failed, 42)));
        // Scanner was stopped by the closed channel long before 100 batches.
        assert_eq!(out.metrics.records_written, 30);
    }

    #[test]
    fn errors_are_coalesced_and_yield_completed_with_errors() {
        let errors: Vec<ScanErrorRecord> = (0..50)
            .map(|i| ScanErrorRecord {
                node_id: None,
                path: format!("C:\\root\\denied{i}"),
                phase: "enumerate".into(),
                os_code: Some(5),
                message: "Access is denied".into(),
            })
            .collect();
        let scanner = Arc::new(MockScanner::new(records(5), errors));
        let cfg = PipelineConfig {
            batch_size: 8,
            queue_capacity_batches: 4,
            progress_interval: Duration::from_millis(1),
        };
        let (out, view, _) = run(
            scanner,
            CountingWriter::default(),
            cfg,
            CancellationToken::new(),
        );
        assert_eq!(out.state, ScanState::CompletedWithErrors);
        assert_eq!(view.errors, 50);
        assert_eq!(out.metrics.errors_written, 50);
        assert_eq!(view.records, 5);
    }

    #[test]
    fn slow_writer_produces_backpressure_within_the_bound() {
        let scanner = Arc::new(MockScanner::new(records(400), vec![]));
        let cfg = PipelineConfig {
            batch_size: 10,
            queue_capacity_batches: 3,
            progress_interval: Duration::from_millis(1),
        };
        let writer = CountingWriter {
            delay_per_batch: Duration::from_millis(2),
            ..Default::default()
        };
        let (out, view, _) = run(scanner, writer, cfg, CancellationToken::new());
        assert_eq!(out.state, ScanState::Completed);
        assert_eq!(view.records, 400);
        assert!(out.metrics.backpressure_waits > 0, "{:?}", out.metrics);
        assert!(out.metrics.peak_queue_depth <= 5, "{:?}", out.metrics);
    }

    #[test]
    fn pre_cancelled_run_is_cancelled_and_still_finalized() {
        let token = CancellationToken::new();
        token.cancel();
        let scanner = Arc::new(MockScanner::new(records(10), vec![]));
        let (out, view, _) = run(
            scanner,
            CountingWriter::default(),
            PipelineConfig::default(),
            token,
        );
        assert_eq!(out.state, ScanState::Cancelled);
        assert_eq!(view.finalized, Some((ScanState::Cancelled, 42)));
        assert_eq!(view.records, 0);
    }
}
