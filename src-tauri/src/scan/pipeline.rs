//! Bounded producer → batch-writer pipeline (ARCHITECTURE.md §6).
//!
//! ```text
//! [scanner-internal queue] ──ChannelSink──▶ sync_channel(queue_capacity) ──▶ writer loop
//!                                                                             ├─ PipelineWriter (SQLite)
//!                                                                             ├─ ProgressCell (live counters + metrics)
//!                                                                             └─ throttled progress callback
//! ```
//!
//! There are *two* chained bounded queues on the way from a directory listing
//! to SQLite, not one. This module owns the second (batches of `batch_size`
//! records, `queue_capacity_batches` of them); a scanner may own a first one
//! upstream of the sink — the Windows walker hands record chunks from its
//! enumeration workers to its collector over its own `sync_channel`. Both are
//! measured (see [`ScannerQueueGauge`]) because measuring only this one
//! understated the records actually resident by roughly a half, and reported
//! together in records by [`PipelineMetrics::records_in_flight_bound`].
//!
//! When the writer is saturated the scanner blocks in `send` (backpressure).
//! Nothing here retains records after they are written. Cancellation is
//! observed by the scanner at batch boundaries; the writer always drains what
//! is already queued so partial results are persisted, then finalizes.

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::domain::{
    FileRecord, ScanControl, ScanErrorRecord, ScanOptions, ScanPhase, ScanProgress, ScanState,
    ScanTarget,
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
    /// Consecutive network errors after which a network target counts as
    /// disconnected. `None` disables the watchdog (local targets).
    pub network_error_streak_limit: Option<u64>,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            batch_size: 2_000,
            queue_capacity_batches: 8,
            progress_interval: Duration::from_millis(250),
            network_error_streak_limit: None,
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
    /// Wall-clock time the writer loop was alive.
    pub elapsed_ms: u64,
    /// Of which spent parked by a user pause (excluded from throughput).
    pub paused_ms: u64,
    pub pauses: u64,
    /// Longest run of consecutive network errors seen (disconnect detection).
    pub network_error_streak: u64,
    /// Highest number of record *chunks* queued inside the scanner, between its
    /// enumeration workers and its collector. A different queue with a
    /// different unit from `peak_queue_depth`, so the two are reported side by
    /// side and must never be summed. Zero for a scanner with no internal queue
    /// (`MockScanner`, import).
    pub peak_scanner_queue_depth: usize,
    /// Times an enumeration worker found that queue full and had to block.
    pub scanner_backpressure_waits: u64,
    /// Capacity of the scanner's queue, in chunks.
    pub scanner_queue_capacity: usize,
    /// Records one scanner chunk may hold — the unit the two counters above are
    /// expressed in, reported so the records-in-flight bound is derivable
    /// rather than assumed.
    pub scanner_chunk_records: usize,
    /// Enumeration workers the scanner ran, each holding one partial chunk.
    pub scanner_workers: usize,
}

impl PipelineMetrics {
    /// Records committed per second of *working* time (pauses excluded).
    pub fn records_per_second(&self) -> f64 {
        let active = self.elapsed_ms.saturating_sub(self.paused_ms);
        if active == 0 {
            return 0.0;
        }
        self.records_written as f64 * 1_000.0 / active as f64
    }

    /// Upper bound on records resident in memory between the enumeration
    /// workers and SQLite, in records.
    ///
    /// This is the number ADR-004 decision 1 is read as bounding.
    /// `peak_queue_depth ≤ queue_capacity_batches + 2` is true of the writer
    /// channel and only of it; the whole pipeline holds
    ///
    /// ```text
    ///   scanner_workers        × scanner_chunk_records   per-worker chunk being filled
    /// + scanner_queue_capacity × scanner_chunk_records   chunks queued to the collector
    /// + batch_size                                       the collector's partial batch
    /// + queue_capacity_batches × batch_size              batches queued to the writer
    /// ```
    ///
    /// With the shipped defaults that is 16 000 + 4 096 + 2 000 + workers×256,
    /// not the 16 000 the writer channel alone suggests. A scanner with no
    /// internal queue reports zeros for the scanner terms and the bound reduces
    /// to the writer channel plus one batch.
    pub fn records_in_flight_bound(&self, config: &PipelineConfig) -> u64 {
        let batch = config.batch_size.max(1) as u64;
        let chunk = self.scanner_chunk_records as u64;
        let scanner = chunk.saturating_mul(
            (self.scanner_workers as u64).saturating_add(self.scanner_queue_capacity as u64),
        );
        scanner
            .saturating_add(batch)
            .saturating_add(batch.saturating_mul(config.queue_capacity_batches.max(1) as u64))
    }
}

// ---------------------------------------------------------------------------
// Live progress shared between the writer loop and session snapshots
// ---------------------------------------------------------------------------

/// Latest progress *and* live pipeline counters for a scan; written by the
/// pipeline, read by session snapshots.
///
/// The counters live here and not only in `PipelineOutcome` because the outcome
/// does not exist until `producer.join()` has returned. Harvesting the atomics
/// only at that point left `ScanSessionSnapshot.metrics` — which the active-scan
/// dashboard renders live — reading all zeros for the entire duration of a
/// running scan. This cell is the shared object both sides already hold, so the
/// pipeline can keep them truthful on its existing progress throttle without a
/// new thread, a new event or a new callback.
#[derive(Debug)]
pub struct ProgressCell {
    progress: Mutex<ScanProgress>,
    metrics: Mutex<PipelineMetrics>,
}

impl ProgressCell {
    pub fn new(phase: ScanPhase) -> Arc<Self> {
        Arc::new(Self {
            progress: Mutex::new(ScanProgress {
                phase,
                files_seen: 0,
                folders_seen: 0,
                logical_bytes: 0,
                allocated_bytes: 0,
                records_committed: 0,
                errors: 0,
                enriched_nodes: 0,
                current_path: None,
            }),
            metrics: Mutex::new(PipelineMetrics::default()),
        })
    }

    pub fn snapshot(&self) -> ScanProgress {
        self.progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut ScanProgress)) {
        f(&mut self.progress.lock().unwrap_or_else(PoisonError::into_inner));
    }

    /// Counters as of the pipeline's last progress publish. Zeros before the
    /// first one, and the final values once the run has ended.
    pub fn metrics(&self) -> PipelineMetrics {
        *self.metrics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Publish the running counters. Called from the writer loop only.
    pub fn publish_metrics(&self, metrics: &PipelineMetrics) {
        *self.metrics.lock().unwrap_or_else(PoisonError::into_inner) = *metrics;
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

// ---------------------------------------------------------------------------
// Scanner-internal queue instrumentation
// ---------------------------------------------------------------------------

/// Occupancy of the bounded queue *inside* a scanner — the first of the two
/// queues described at the top of this module.
///
/// Accounted exactly like [`QueueStats`]: a producer counts a message from the
/// moment it commits to sending and the consumer uncounts after `recv`. Unlike
/// the writer channel this one has *many* producers, so the peak it may
/// legitimately report is `capacity + workers + 1` — the queued messages, one
/// per worker blocked mid-handover, and one already received but not yet
/// uncounted — not the `capacity + 2` a single-producer channel is bounded by.
///
/// `capacity`, `chunk_records` and `workers` are declared once by the scanner
/// at the start of a run. They are what makes the reported depth convertible
/// into records, and hence what makes the pipeline's real memory bound
/// derivable instead of guessed (see
/// [`PipelineMetrics::records_in_flight_bound`]).
#[derive(Debug, Default)]
pub struct ScannerQueueGauge {
    depth: AtomicIsize,
    peak: AtomicUsize,
    waits: AtomicUsize,
    capacity: AtomicUsize,
    chunk_records: AtomicUsize,
    workers: AtomicUsize,
}

impl ScannerQueueGauge {
    /// Declare the bounds of the queue being measured. Idempotent; call once
    /// per run, before any worker sends.
    pub fn describe(&self, capacity: usize, chunk_records: usize, workers: usize) {
        self.capacity.store(capacity, Ordering::SeqCst);
        self.chunk_records.store(chunk_records, Ordering::SeqCst);
        self.workers.store(workers, Ordering::SeqCst);
    }

    /// A producer is about to hand a message over.
    pub fn enqueuing(&self) {
        let depth = self.depth.fetch_add(1, Ordering::SeqCst) + 1;
        if depth > 0 {
            self.peak.fetch_max(depth as usize, Ordering::SeqCst);
        }
    }

    /// The queue was full and the producer had to block.
    pub fn waited(&self) {
        self.waits.fetch_add(1, Ordering::SeqCst);
    }

    /// A message left the queue (or was never enqueued after all).
    pub fn dequeued(&self) {
        self.depth.fetch_sub(1, Ordering::SeqCst);
    }

    /// Copy the counters into `metrics`. Lock-free, so it is cheap enough to
    /// run on every throttled progress publish.
    pub(crate) fn read_into(&self, metrics: &mut PipelineMetrics) {
        metrics.peak_scanner_queue_depth = self.peak.load(Ordering::SeqCst);
        metrics.scanner_backpressure_waits = self.waits.load(Ordering::SeqCst) as u64;
        metrics.scanner_queue_capacity = self.capacity.load(Ordering::SeqCst);
        metrics.scanner_chunk_records = self.chunk_records.load(Ordering::SeqCst);
        metrics.scanner_workers = self.workers.load(Ordering::SeqCst);
    }
}

thread_local! {
    /// The gauge the scanner running on *this* thread publishes into.
    ///
    /// `Scanner::scan` is a shared contract implemented by the walker, the mock
    /// and the import path alike, so the handle is installed on the producer
    /// thread `run_pipeline` owns rather than threaded through that signature.
    /// A scanner reads it once at the start of its run and clones it into its
    /// workers; one that has no internal queue simply never asks.
    static SCANNER_GAUGE: RefCell<Option<Arc<ScannerQueueGauge>>> = const { RefCell::new(None) };
}

/// Clears the thread's gauge however `with_scanner_queue_gauge` is left,
/// including by a panic caught further out.
struct GaugeGuard;

impl Drop for GaugeGuard {
    fn drop(&mut self) {
        SCANNER_GAUGE.with(|cell| *cell.borrow_mut() = None);
    }
}

/// Install `gauge` for the current thread for the duration of `f`.
pub fn with_scanner_queue_gauge<R>(gauge: Arc<ScannerQueueGauge>, f: impl FnOnce() -> R) -> R {
    SCANNER_GAUGE.with(|cell| *cell.borrow_mut() = Some(gauge));
    let _clear = GaugeGuard;
    f()
}

/// The gauge a scanner should publish its internal queue into, if the caller
/// installed one. Call from the thread `Scanner::scan` runs on.
pub fn scanner_queue_gauge() -> Option<Arc<ScannerQueueGauge>> {
    SCANNER_GAUGE.with(|cell| cell.borrow().clone())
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

/// Callback the pipeline uses to hand a paused scan back to the orchestrator.
///
/// It is invoked on the writer thread once the scanner has parked and the
/// channel has drained, so the implementation may safely release the scan's
/// worker permits and block until the user resumes.
pub trait PauseCoordinator: Send {
    /// Return `true` to continue scanning (resources re-acquired), `false` if
    /// the scan was cancelled while paused.
    fn park(&mut self) -> bool;
}

/// Inputs for [`run_pipeline`].
pub struct PipelineRun<'a> {
    pub scanner: Arc<dyn Scanner>,
    pub target: ScanTarget,
    pub options: ScanOptions,
    pub writer: Box<dyn PipelineWriter>,
    pub control: ScanControl,
    pub config: PipelineConfig,
    /// `None` when the scan cannot be paused (no coordinator wired).
    pub pause: Option<&'a mut dyn PauseCoordinator>,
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
        control,
        config,
        mut pause,
        progress,
        on_progress,
        on_finalizing,
        now_ms,
    } = run;
    let started = Instant::now();
    options.batch_size = config.batch_size.max(1);

    let (tx, rx) = sync_channel::<Message>(config.queue_capacity_batches.max(1));
    let stats = Arc::new(QueueStats::default());
    // Handed to the scanner through the producer thread so its own bounded
    // queue is measured too; stays all-zero for a scanner that has none.
    let scanner_gauge = Arc::new(ScannerQueueGauge::default());
    let mut sink = ChannelSink {
        tx,
        stats: Arc::clone(&stats),
        progress: Arc::clone(&progress),
    };
    progress.update(|p| p.phase = ScanPhase::Enumerating);

    let display_path = target.display_path.clone();
    let producer = {
        let scanner = Arc::clone(&scanner);
        let control = control.clone();
        let gauge = Arc::clone(&scanner_gauge);
        thread::Builder::new()
            .name("omnispace-scan-enumerate".into())
            .spawn(move || {
                with_scanner_queue_gauge(gauge, || {
                    catch_unwind(AssertUnwindSafe(|| {
                        scanner.scan(&target, &options, &mut sink, &control)
                    }))
                    .unwrap_or_else(|_| {
                        Err(ScanFailure::Internal(AppError::internal(
                            "SCAN_PANIC",
                            "The scanner stopped unexpectedly",
                        )))
                    })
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

    // Cloned so the closure's borrows never collide with the drain loop's.
    let publish_stats = Arc::clone(&stats);
    let publish_gauge = Arc::clone(&scanner_gauge);
    let mut publish = |metrics: &mut PipelineMetrics, force: bool| {
        let due = last_emit.is_none_or(|t| t.elapsed() >= config.progress_interval);
        if force || due {
            // Refresh the queue counters here rather than only after
            // `producer.join()`: they are lock-free atomics, this closure
            // already fires on the `progress_interval` throttle, and it is what
            // makes `ScanSessionSnapshot.metrics` describe a scan that is still
            // running instead of reading zero until it ends.
            harvest(metrics, &publish_stats, &publish_gauge, started);
            metrics.progress_events += 1;
            progress.publish_metrics(metrics);
            let snapshot = progress.snapshot();
            on_progress(&snapshot);
            last_emit = Some(Instant::now());
        }
    };

    let mut watch = NetworkWatch {
        limit: config.network_error_streak_limit,
        ..NetworkWatch::default()
    };
    let mut disconnected: Option<AppError> = None;
    let mut paused_total = Duration::ZERO;
    let tick = config.progress_interval.max(Duration::from_millis(25));

    'drain: loop {
        let first = match rx.recv_timeout(tick) {
            Ok(message) => message,
            Err(RecvTimeoutError::Disconnected) => break 'drain,
            Err(RecvTimeoutError::Timeout) => {
                publish(&mut metrics, false);
                // A quiet channel with a pause in force means every scanner
                // thread has parked at a job boundary (no open handles), so
                // the scan can hand its resources back.
                if control.is_pause_requested() {
                    match pause.as_deref_mut() {
                        Some(coordinator) => {
                            let parked_at = Instant::now();
                            metrics.pauses += 1;
                            let resumed = coordinator.park();
                            paused_total += parked_at.elapsed();
                            // Keep the live view honest across the park: the
                            // next publish would otherwise report all of the
                            // parked time as working time.
                            metrics.paused_ms = paused_total.as_millis() as u64;
                            control.release_pause();
                            if !resumed {
                                break 'drain;
                            }
                        }
                        // No coordinator: pause is not supported for this run
                        // and must never look like it worked.
                        None => control.release_pause(),
                    }
                }
                continue 'drain;
            }
        };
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
                            let r = write_errors(
                                &mut *writer,
                                &error_buf,
                                &mut metrics,
                                &progress,
                                &mut watch,
                            );
                            error_buf.clear();
                            error_buf.push(e);
                            if r.is_err() {
                                break r;
                            }
                        }
                        Ok(Message::Records(batch)) => {
                            stats.dequeued();
                            let r = write_errors(
                                &mut *writer,
                                &error_buf,
                                &mut metrics,
                                &progress,
                                &mut watch,
                            );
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
                            let r = write_errors(
                                &mut *writer,
                                &error_buf,
                                &mut metrics,
                                &progress,
                                &mut watch,
                            );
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
        if watch.tripped && disconnected.is_none() {
            // The share went away: stop enumerating, keep everything already
            // committed and report a retryable network failure.
            disconnected = Some(target_disconnected(&display_path, watch.streak));
            control.cancel();
        }
        metrics.network_error_streak = watch.peak;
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
    harvest(&mut metrics, &stats, &scanner_gauge, started);
    metrics.network_error_streak = watch.peak;
    metrics.paused_ms = paused_total.as_millis() as u64;

    let (state, failure, outcome) = match (writer_failure, disconnected, scanner_result) {
        (Some(err), _, r) => (ScanState::Failed, Some(err), r.ok()),
        // Disconnect: partial results are kept and clearly labelled; with
        // nothing committed there is no scan to inspect, so it is a failure.
        (None, Some(err), r) if metrics.records_written > 0 => {
            (ScanState::CompletedWithErrors, Some(err), r.ok())
        }
        (None, Some(err), _) => (ScanState::Failed, Some(err), None),
        (None, None, Ok(outcome)) => {
            let state = if metrics.errors_written > 0 || outcome.errors > 0 {
                ScanState::CompletedWithErrors
            } else {
                ScanState::Completed
            };
            (state, None, Some(outcome))
        }
        (None, None, Err(ScanFailure::Cancelled)) => (ScanState::Cancelled, None, None),
        (None, None, Err(failure)) => (ScanState::Failed, Some(AppError::from(failure)), None),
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

/// Copy both bounded queues' lock-free counters, and the wall clock, into
/// `metrics`. Called on every throttled publish and once more at the end, so
/// the values a caller reads mid-run and the values it reads afterwards are
/// produced by the same code.
fn harvest(
    metrics: &mut PipelineMetrics,
    stats: &QueueStats,
    scanner: &ScannerQueueGauge,
    started: Instant,
) {
    metrics.peak_queue_depth = stats.peak.load(Ordering::SeqCst);
    metrics.backpressure_waits = stats.waits.load(Ordering::SeqCst) as u64;
    scanner.read_into(metrics);
    metrics.elapsed_ms = started.elapsed().as_millis() as u64;
}

/// Consecutive-network-error detector: how a share that disappears mid-scan
/// announces itself (a burst of `ERROR_NETNAME_DELETED`/`ERROR_UNEXP_NET_ERR`
/// against every path) rather than a single fatal error.
#[derive(Debug, Default)]
struct NetworkWatch {
    limit: Option<u64>,
    streak: u64,
    peak: u64,
    tripped: bool,
}

impl NetworkWatch {
    fn observe(&mut self, errors: &[ScanErrorRecord]) {
        for error in errors {
            if error.os_code.is_some_and(ErrorCategory::is_network_os_code) {
                self.streak += 1;
                self.peak = self.peak.max(self.streak);
            } else {
                self.streak = 0;
            }
        }
        if let Some(limit) = self.limit {
            self.tripped |= self.streak >= limit;
        }
    }
}

fn target_disconnected(display_path: &str, streak: u64) -> AppError {
    AppError::new(
        ErrorCategory::Network,
        "TARGET_DISCONNECTED",
        format!("Lost the connection to {display_path} while scanning"),
    )
    .with_details(format!(
        "{streak} consecutive network errors; everything scanned before the \
         interruption was kept. Reconnect and scan again to complete it."
    ))
    .with_path(display_path.to_string())
    .retryable(true)
}

fn write_errors(
    writer: &mut dyn PipelineWriter,
    errors: &[ScanErrorRecord],
    metrics: &mut PipelineMetrics,
    progress: &ProgressCell,
    watch: &mut NetworkWatch,
) -> AppResult<()> {
    if errors.is_empty() {
        return Ok(());
    }
    watch.observe(errors);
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
        control: ScanControl,
    ) -> (PipelineOutcome, CountingWriterView, Vec<ScanProgress>) {
        run_with_pause(scanner, writer, config, control, None)
    }

    fn run_with_pause(
        scanner: Arc<dyn Scanner>,
        writer: CountingWriter,
        config: PipelineConfig,
        control: ScanControl,
        pause: Option<&mut TestPause>,
    ) -> (PipelineOutcome, CountingWriterView, Vec<ScanProgress>) {
        let mut pause = pause;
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
            control,
            config,
            // Coerce at the call so the trait object borrows only for the run.
            pause: pause
                .as_mut()
                .map(|p| &mut **p as &mut dyn PauseCoordinator),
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
            ..PipelineConfig::default()
        };
        let (out, view, events) = run(scanner, CountingWriter::default(), cfg, ScanControl::new());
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
            ..PipelineConfig::default()
        };
        let writer = CountingWriter {
            fail_after_batches: Some(3),
            ..Default::default()
        };
        let (out, view, _) = run(scanner, writer, cfg, ScanControl::new());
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
            ..PipelineConfig::default()
        };
        let (out, view, _) = run(scanner, CountingWriter::default(), cfg, ScanControl::new());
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
            ..PipelineConfig::default()
        };
        let writer = CountingWriter {
            delay_per_batch: Duration::from_millis(2),
            ..Default::default()
        };
        let (out, view, _) = run(scanner, writer, cfg, ScanControl::new());
        assert_eq!(out.state, ScanState::Completed);
        assert_eq!(view.records, 400);
        assert!(out.metrics.backpressure_waits > 0, "{:?}", out.metrics);
        assert!(out.metrics.peak_queue_depth <= 5, "{:?}", out.metrics);
    }

    #[test]
    fn pre_cancelled_run_is_cancelled_and_still_finalized() {
        let control = ScanControl::new();
        control.cancel();
        let scanner = Arc::new(MockScanner::new(records(10), vec![]));
        let (out, view, _) = run(
            scanner,
            CountingWriter::default(),
            PipelineConfig::default(),
            control,
        );
        assert_eq!(out.state, ScanState::Cancelled);
        assert_eq!(view.finalized, Some((ScanState::Cancelled, 42)));
        assert_eq!(view.records, 0);
    }

    /// Records the park callback and resumes after the first call.
    struct TestPause {
        control: ScanControl,
        parks: Arc<AtomicUsize>,
        cancel_instead: bool,
    }

    impl PauseCoordinator for TestPause {
        fn park(&mut self) -> bool {
            self.parks.fetch_add(1, Ordering::SeqCst);
            if self.cancel_instead {
                self.control.cancel();
                return false;
            }
            thread::sleep(Duration::from_millis(30));
            true
        }
    }

    #[test]
    fn a_paused_run_parks_the_writer_and_resumes_without_losing_records() {
        let control = ScanControl::new();
        let scanner = Arc::new(
            MockScanner::new(records(60), vec![]).with_batch_delay(Duration::from_millis(4)),
        );
        let parks = Arc::new(AtomicUsize::new(0));
        let mut pause = TestPause {
            control: control.clone(),
            parks: Arc::clone(&parks),
            cancel_instead: false,
        };
        let pauser = {
            let control = control.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(20));
                control.request_pause();
                thread::sleep(Duration::from_millis(60));
                control.request_resume();
            })
        };
        let cfg = PipelineConfig {
            batch_size: 5,
            queue_capacity_batches: 2,
            progress_interval: Duration::from_millis(10),
            ..PipelineConfig::default()
        };
        let (out, view, _) = run_with_pause(
            scanner,
            CountingWriter::default(),
            cfg,
            control,
            Some(&mut pause),
        );
        pauser.join().unwrap();
        assert_eq!(out.state, ScanState::Completed);
        assert_eq!(view.records, 60, "no record is lost across a pause");
        assert!(parks.load(Ordering::SeqCst) >= 1, "the writer parked");
        assert!(out.metrics.pauses >= 1);
        assert!(out.metrics.paused_ms > 0);
        assert!(
            out.metrics.records_per_second() > 0.0,
            "throughput excludes paused time"
        );
    }

    #[test]
    fn cancelling_while_paused_finalizes_the_partial_scan() {
        let control = ScanControl::new();
        control.request_pause();
        let scanner = Arc::new(MockScanner::new(records(10), vec![]));
        let mut pause = TestPause {
            control: control.clone(),
            parks: Arc::new(AtomicUsize::new(0)),
            cancel_instead: true,
        };
        let cfg = PipelineConfig {
            progress_interval: Duration::from_millis(10),
            ..PipelineConfig::default()
        };
        let (out, view, _) = run_with_pause(
            scanner,
            CountingWriter::default(),
            cfg,
            control,
            Some(&mut pause),
        );
        assert_eq!(out.state, ScanState::Cancelled);
        assert_eq!(view.finalized, Some((ScanState::Cancelled, 42)));
    }

    #[test]
    fn a_burst_of_network_errors_ends_the_scan_but_keeps_partial_results() {
        let errors: Vec<ScanErrorRecord> = (0..40)
            .map(|i| ScanErrorRecord {
                node_id: None,
                path: format!("\\\\fs01\\share\\d{i}"),
                phase: "enumerate".into(),
                // ERROR_NETNAME_DELETED: the share went away mid-scan.
                os_code: Some(64),
                message: "The specified network name is no longer available".into(),
            })
            .collect();
        let scanner = Arc::new(MockScanner::new(records(20), errors));
        let cfg = PipelineConfig {
            batch_size: 5,
            queue_capacity_batches: 4,
            progress_interval: Duration::from_millis(5),
            network_error_streak_limit: Some(8),
        };
        let (out, view, _) = run(scanner, CountingWriter::default(), cfg, ScanControl::new());
        assert_eq!(
            out.state,
            ScanState::CompletedWithErrors,
            "partial results are kept, not thrown away"
        );
        let failure = out.failure.unwrap();
        assert_eq!(failure.code, "TARGET_DISCONNECTED");
        assert!(failure.retryable);
        assert_eq!(view.records, 20);
        assert!(view.errors >= 8);
        assert!(out.metrics.network_error_streak >= 8);
        assert!(matches!(
            view.finalized,
            Some((ScanState::CompletedWithErrors, _))
        ));
    }

    #[test]
    fn local_scans_ignore_the_disconnect_watchdog() {
        let errors: Vec<ScanErrorRecord> = (0..40)
            .map(|i| ScanErrorRecord {
                node_id: None,
                path: format!("C:\\root\\d{i}"),
                phase: "enumerate".into(),
                os_code: Some(64),
                message: "transient".into(),
            })
            .collect();
        let scanner = Arc::new(MockScanner::new(records(20), errors));
        let (out, _, _) = run(
            scanner,
            CountingWriter::default(),
            PipelineConfig {
                progress_interval: Duration::from_millis(5),
                ..PipelineConfig::default()
            },
            ScanControl::new(),
        );
        assert_eq!(out.state, ScanState::CompletedWithErrors);
        assert!(
            out.failure.is_none(),
            "no disconnect verdict without a limit"
        );
    }
}
