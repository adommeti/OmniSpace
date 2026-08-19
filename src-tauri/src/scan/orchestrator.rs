//! `ScanManager`: registry of concurrent, independently cancellable scan
//! sessions (ARCHITECTURE.md §7).
//!
//! One `ScanSession` per scan owns: its cancellation token, its progress cell,
//! its worker permits and its runner thread. Sessions never share a database
//! (`ScanDb::create` refuses an existing file) and a cancelled/failed session
//! cannot influence another beyond returning permits to the shared budget.
//!
//! Threading: `start_scan` spawns one runner thread per scan; the runner runs
//! the writer loop and the pipeline spawns one scanner thread. Both are bounded
//! by `max_concurrent_scans`. No async runtime is required, so the manager is
//! fully testable outside Tauri.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::db::{AppDirs, CatalogDb, CatalogScan, NewScan, ScanDb, ScanLifecycle, ScanWriter};
use crate::domain::{
    ScanControl, ScanId, ScanOptions, ScanPhase, ScanProgress, ScanSource, ScanState, ScanTarget,
};
use crate::enrichment::{
    enrich_owners, OwnerEnricher, OwnerEnrichmentConfig, OwnerEnrichmentOutcome, SidResolver,
};
use crate::error::{AppError, AppResult, ErrorCategory};

use super::budget::AcquireError;
use super::config::{is_network_target, ScanResourceConfig};
use super::governor::{ResourceSnapshot, ScanGovernor, WorkerGrant};
use super::pipeline::{
    run_pipeline, PauseCoordinator, PipelineConfig, PipelineMetrics, PipelineOutcome, PipelineRun,
    ProgressCell,
};
use super::summary::{allocated_available, ScanEvent, ScanEventKind, ScanSummary};
use super::time::now_ms;
use super::traits::Scanner;

/// Legacy alias kept for callers written against Phase 00.
pub type ScanManagerConfig = ScanResourceConfig;

/// Terminal sessions kept in the in-memory registry after they finish.
///
/// A finished scan's authoritative record is its catalog row: `complete_session`
/// writes the counters there straight from the scan database. The `Session`
/// struct is therefore a *cache* once the scan is terminal — it exists so the
/// dashboard can still show a scan that has just finished, and so `cancel` and
/// `summary` can answer from memory rather than the catalog.
///
/// Keeping every one of them for the process lifetime retained each scan's
/// target, display name, progress, metrics, failure and `JoinHandle` forever,
/// and grew `ScanDiagnostics.sessions` — which the UI polls every two seconds —
/// without bound. The registration cap counts only *non-terminal* sessions, so
/// it never bounded this. Raising that cap would not fix it either; the fix is
/// to stop retaining records the catalog already owns.
///
/// Evicting a terminal session loses nothing a caller can observe:
/// `summary`/`list_summaries` fall back to `ScanSummary::from_catalog`, and
/// `cancel` still answers with the recorded terminal state (or `SCAN_NOT_ACTIVE`
/// for a scan the catalog has as live) rather than `SCAN_NOT_FOUND`.
pub const TERMINAL_SESSION_RETENTION: usize = 8;

// ---------------------------------------------------------------------------
// Event sink
// ---------------------------------------------------------------------------

/// Receives bounded scan events. Tauri emits them to the webview; tests collect.
pub trait ScanEventSink: Send + Sync {
    fn scan_event(&self, event: &ScanEvent);
}

/// Discards events (headless use, benchmarks).
#[derive(Debug, Default)]
pub struct NoopEvents;

impl ScanEventSink for NoopEvents {
    fn scan_event(&self, _event: &ScanEvent) {}
}

/// Records every event; for tests asserting throttling and state sequences.
#[derive(Debug, Default)]
pub struct CollectingEvents(Mutex<Vec<ScanEvent>>);

impl CollectingEvents {
    pub fn events(&self) -> Vec<ScanEvent> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    pub fn for_scan(&self, scan_id: &ScanId) -> Vec<ScanEvent> {
        self.events()
            .into_iter()
            .filter(|e| &e.scan.scan_id == scan_id)
            .collect()
    }
}

impl ScanEventSink for CollectingEvents {
    fn scan_event(&self, event: &ScanEvent) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event.clone());
    }
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

/// Bounded, serialisable view of a live session: what the active-scan
/// dashboard and the diagnostics export are built from. Contains no secrets —
/// paths and counters only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSessionSnapshot {
    pub scan_id: ScanId,
    pub display_name: String,
    pub target: ScanTarget,
    pub state: ScanState,
    pub progress: ScanProgress,
    pub metrics: PipelineMetrics,
    /// Worker permits currently held (0 while queued, paused or finished).
    pub workers: usize,
    /// Permits the scan asked for; smaller grants mean the machine is busy.
    pub requested_workers: usize,
    /// Waiting for a concurrency slot or for worker permits.
    pub waiting_for_resources: bool,
    /// SMB target: governed by the network budget/preset.
    pub network: bool,
    /// Pause is only offered while enumerating (see `ScanManager::pause`).
    pub pausable: bool,
    pub pause_requested: bool,
    pub paused_ms: u64,
    /// Records committed per second of working time (pauses excluded).
    pub records_per_second: f64,
    pub bytes_per_second: f64,
    /// Unix ms of the last lifecycle heartbeat written to the catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<AppError>,
}

struct Session {
    scan_id: ScanId,
    target: ScanTarget,
    display_name: String,
    source: ScanSource,
    started_at: i64,
    estimated_objects: Option<u64>,
    control: ScanControl,
    progress: Arc<ProgressCell>,
    state: Mutex<ScanState>,
    metrics: Mutex<PipelineMetrics>,
    workers: Mutex<usize>,
    /// Permits asked for, and the count to restore when resuming.
    requested_workers: Mutex<usize>,
    /// Live worker permits; taken away while paused.
    grant: Mutex<Option<WorkerGrant>>,
    waiting_for_resources: Mutex<bool>,
    paused_ms: Mutex<u64>,
    paused_since: Mutex<Option<Instant>>,
    heartbeat_at: Mutex<Option<i64>>,
    last_heartbeat: Mutex<Option<Instant>>,
    failure: Mutex<Option<AppError>>,
    completed_at: Mutex<Option<i64>>,
    /// Order in which this session reached a terminal state; 0 while live.
    /// `completed_at` is millisecond wall-clock and ties, so retention needs a
    /// sequence it can order strictly.
    retired_seq: AtomicU64,
    done: (Mutex<bool>, Condvar),
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl Session {
    fn state(&self) -> ScanState {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_state(&self, state: ScanState) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state;
    }

    fn set_workers(&self, workers: usize) {
        *self.workers.lock().unwrap_or_else(PoisonError::into_inner) = workers;
    }

    fn set_waiting(&self, waiting: bool) {
        *self
            .waiting_for_resources
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = waiting;
    }

    /// Hand the worker permits back to the global budget (pause, completion).
    fn release_grant(&self) {
        let taken = self
            .grant
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        drop(taken);
        self.set_workers(0);
    }

    fn hold_grant(&self, grant: WorkerGrant) {
        self.set_workers(grant.workers());
        *self.grant.lock().unwrap_or_else(PoisonError::into_inner) = Some(grant);
    }

    fn paused_total_ms(&self) -> u64 {
        let base = *self
            .paused_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let live = self
            .paused_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map_or(0, |t| t.elapsed().as_millis() as u64);
        base + live
    }

    /// Pause is honoured at an enumeration job boundary only; once the scan is
    /// aggregating/enriching/finalizing there is nothing left to park, so the
    /// request is refused rather than silently ignored. `Queued` counts too:
    /// the pipeline flips the phase to `Enumerating` a moment after the state
    /// becomes `Running`, and a request in that window parks at the first
    /// boundary like any other.
    fn pausable(&self) -> bool {
        matches!(self.state(), ScanState::Running)
            && matches!(
                self.progress.snapshot().phase,
                ScanPhase::Queued | ScanPhase::Enumerating
            )
    }

    fn snapshot(&self) -> ScanSessionSnapshot {
        let metrics = *self.metrics.lock().unwrap_or_else(PoisonError::into_inner);
        let progress = self.progress.snapshot();
        let paused_ms = self.paused_total_ms();
        let elapsed_ms = (now_ms() - self.started_at).max(0) as u64;
        let working_ms = elapsed_ms.saturating_sub(paused_ms).max(1);
        let records = progress.records_committed;
        ScanSessionSnapshot {
            scan_id: self.scan_id.clone(),
            display_name: self.display_name.clone(),
            target: self.target.clone(),
            state: self.state(),
            workers: *self.workers.lock().unwrap_or_else(PoisonError::into_inner),
            requested_workers: *self
                .requested_workers
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            waiting_for_resources: *self
                .waiting_for_resources
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            network: is_network_target(self.target.target_kind),
            pausable: self.pausable(),
            pause_requested: self.control.is_pause_requested(),
            paused_ms,
            records_per_second: records as f64 * 1_000.0 / working_ms as f64,
            bytes_per_second: progress.logical_bytes as f64 * 1_000.0 / working_ms as f64,
            heartbeat_at: *self
                .heartbeat_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            progress,
            metrics,
            failure: self
                .failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }

    /// Live summary (used for events; the catalog row is authoritative for
    /// terminal scans, see `ScanManager::summary`).
    fn summary(&self) -> ScanSummary {
        let progress = self.progress.snapshot();
        let state = self.state();
        ScanSummary {
            scan_id: self.scan_id.clone(),
            display_name: self.display_name.clone(),
            display_path: self.target.display_path.clone(),
            target_kind: self.target.target_kind,
            state,
            source: self.source,
            profile: self.target.scan_profile,
            started_at: super::time::iso8601_utc(self.started_at),
            completed_at: self
                .completed_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .map(super::time::iso8601_utc),
            file_count: progress.files_seen,
            folder_count: progress.folders_seen,
            logical_bytes: progress.logical_bytes,
            allocated_bytes: Some(progress.allocated_bytes),
            error_count: progress.errors,
            progress: (!state.is_terminal()).then_some(progress),
            estimated_objects: self.estimated_objects,
            pause_requested: self.control.is_pause_requested() && state == ScanState::Running,
            failure: self
                .failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            // A scan that is still running cannot be stale: it is being
            // rebuilt right now. The catalog row carries the flag afterwards.
            stale_at: None,
        }
    }

    /// Adopt the counters the pipeline has published so far. Called from the
    /// pipeline's own throttled progress callback, which is what keeps
    /// `ScanSessionSnapshot.metrics` truthful while the scan is still running:
    /// before this, `self.metrics` was written once, after `producer.join()`,
    /// so every snapshot taken during a scan reported zeros.
    fn adopt_live_metrics(&self) {
        let live = self.progress.metrics();
        *self.metrics.lock().unwrap_or_else(PoisonError::into_inner) = live;
    }

    fn mark_done(&self) {
        let (lock, cv) = &self.done;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cv.notify_all();
    }
}

// ---------------------------------------------------------------------------
// Manager
// ---------------------------------------------------------------------------

/// Everything needed to start one scan.
pub struct StartScan {
    pub target: ScanTarget,
    pub options: ScanOptions,
    /// Friendly name shown in the UI.
    pub display_name: String,
    pub scanner: Arc<dyn Scanner>,
}

/// Owns every live `ScanSession`. Thread-safe; share via `Arc` in Tauri state.
pub struct ScanManager {
    config: ScanResourceConfig,
    governor: Arc<ScanGovernor>,
    dirs: AppDirs,
    catalog: Arc<Mutex<CatalogDb>>,
    events: Arc<dyn ScanEventSink>,
    sessions: Mutex<HashMap<ScanId, Arc<Session>>>,
    id_counter: AtomicU64,
    /// Stamps the order in which sessions retire, so retention can keep the
    /// most recently finished ones (see [`TERMINAL_SESSION_RETENTION`]).
    retire_counter: AtomicU64,
    /// Owner-enrichment providers used for the `Enriching` phase when a
    /// scan asks for owners (Admin profile / custom toggle).
    owner_enricher: Arc<dyn OwnerEnricher>,
    sid_resolver: Arc<dyn SidResolver>,
}

/// Platform default enrichment: Win32 security descriptors on Windows; on
/// other platforms the mock scanner already stores SIDs, so the enricher is a
/// pass-through and the resolver knows the fixture SID families.
#[cfg(windows)]
fn default_owner_providers() -> (Arc<dyn OwnerEnricher>, Arc<dyn SidResolver>) {
    (
        Arc::new(crate::scan::windows::Win32OwnerEnricher),
        Arc::new(crate::scan::windows::Win32SidResolver::new()),
    )
}

#[cfg(not(windows))]
fn default_owner_providers() -> (Arc<dyn OwnerEnricher>, Arc<dyn SidResolver>) {
    (
        Arc::new(crate::enrichment::MockOwnerEnricher::passthrough()),
        Arc::new(crate::enrichment::MockSidResolver::new()),
    )
}

impl std::fmt::Debug for ScanManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanManager")
            .field("config", &self.config)
            .field("resources", &self.governor.snapshot())
            .finish()
    }
}

impl ScanManager {
    pub fn new(
        config: ScanResourceConfig,
        dirs: AppDirs,
        catalog: Arc<Mutex<CatalogDb>>,
        events: Arc<dyn ScanEventSink>,
    ) -> Self {
        let config = config.validated();
        let (owner_enricher, sid_resolver) = default_owner_providers();
        Self {
            governor: Arc::new(ScanGovernor::new(config)),
            config,
            dirs,
            catalog,
            events,
            sessions: Mutex::new(HashMap::new()),
            id_counter: AtomicU64::new(0),
            retire_counter: AtomicU64::new(0),
            owner_enricher,
            sid_resolver,
        }
    }

    /// Replace the owner-enrichment providers (tests, alternative adapters).
    pub fn with_owner_enrichment(
        mut self,
        enricher: Arc<dyn OwnerEnricher>,
        resolver: Arc<dyn SidResolver>,
    ) -> Self {
        self.owner_enricher = enricher;
        self.sid_resolver = resolver;
        self
    }

    pub fn config(&self) -> &ScanResourceConfig {
        &self.config
    }

    /// Global resource manager (worker budgets + admission control).
    pub fn governor(&self) -> &Arc<ScanGovernor> {
        &self.governor
    }

    /// Non-secret snapshot of the global budgets for diagnostics/dashboard.
    pub fn resources(&self) -> ResourceSnapshot {
        self.governor.snapshot()
    }

    pub fn dirs(&self) -> &AppDirs {
        &self.dirs
    }

    pub fn catalog(&self) -> &Arc<Mutex<CatalogDb>> {
        &self.catalog
    }

    fn pipeline_config(&self, kind: crate::domain::TargetKind) -> PipelineConfig {
        PipelineConfig {
            batch_size: self.config.batch_size,
            queue_capacity_batches: self.config.queue_capacity_batches,
            progress_interval: Duration::from_millis(self.config.progress_interval_ms),
            // Only network targets can be "disconnected"; a burst of the same
            // errors locally is not a reason to stop.
            network_error_streak_limit: is_network_target(kind)
                .then_some(self.config.network_error_streak_limit),
        }
    }

    /// Number of sessions that have not reached a terminal state.
    pub fn active_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|s| !s.state().is_terminal())
            .count()
    }

    fn next_scan_id(&self) -> ScanId {
        let n = self.id_counter.fetch_add(1, Ordering::SeqCst);
        ScanId::new(format!("scan-{:x}-{:03x}", now_ms(), n & 0xfff))
    }

    /// Create the database, register the session and start the runner thread.
    /// Returns immediately; the summary is `Queued` unless the runner already
    /// won its resource grant.
    pub fn start_scan(self: &Arc<Self>, req: StartScan) -> AppResult<ScanSummary> {
        let StartScan {
            target,
            options,
            display_name,
            scanner,
        } = req;
        let started_at = now_ms();

        // The catalog lock is also the interlock with start-up recovery
        // (`AppState::recover_incomplete_scans` holds it for its whole run).
        // Registering the session, creating the database file and writing the
        // catalog row all happen under it, so recovery can never observe a
        // half-started scan: neither an unknown database file in `scans/`
        // (which it would treat as a crashed orphan and finalize *while the
        // scan is writing to it*) nor a catalog row without a live session.
        // Lock order is catalog -> sessions everywhere (see `list_summaries`).
        let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
        let estimated_objects = Self::estimate_objects(&catalog, &target.display_path);

        // Reserve the slot, the id and the session under the sessions lock so
        // two callers cannot both pass the concurrency check.
        let (session, db_path) = {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            // Registration is the only moment the registry can grow, so it is
            // where the terminal-session cache is trimmed back to its retention
            // window. Nothing else in the process ever removed one.
            evict_retired_sessions(&mut sessions, TERMINAL_SESSION_RETENTION);
            let active = sessions
                .values()
                .filter(|s| !s.state().is_terminal())
                .count();
            // Running scans are capped by the governor (extra scans wait in
            // `Queued`); this cap bounds how long that queue may get, so the
            // process never accumulates unbounded waiting runner threads.
            if active >= self.config.max_registered_scans {
                return Err(AppError::new(
                    ErrorCategory::Operation,
                    "SCAN_LIMIT_REACHED",
                    format!(
                        "At most {} scans may be queued or running at once ({} run at a time)",
                        self.config.max_registered_scans, self.config.max_concurrent_scans
                    ),
                )
                .retryable(true));
            }
            let mut scan_id = self.next_scan_id();
            let mut path = self.dirs.scan_db(&scan_id)?;
            let mut attempts = 0;
            while sessions.contains_key(&scan_id) || path.exists() {
                attempts += 1;
                if attempts > 8 {
                    return Err(AppError::internal(
                        "SCAN_ID_COLLISION",
                        "Could not allocate a unique scan id",
                    ));
                }
                scan_id = self.next_scan_id();
                path = self.dirs.scan_db(&scan_id)?;
            }
            let session = Arc::new(Session {
                scan_id: scan_id.clone(),
                target: target.clone(),
                display_name: display_name.clone(),
                source: ScanSource::Local,
                started_at,
                estimated_objects,
                control: ScanControl::new(),
                progress: ProgressCell::new(ScanPhase::Queued),
                state: Mutex::new(ScanState::Queued),
                metrics: Mutex::new(PipelineMetrics::default()),
                workers: Mutex::new(0),
                requested_workers: Mutex::new(0),
                grant: Mutex::new(None),
                waiting_for_resources: Mutex::new(true),
                paused_ms: Mutex::new(0),
                paused_since: Mutex::new(None),
                heartbeat_at: Mutex::new(None),
                last_heartbeat: Mutex::new(None),
                failure: Mutex::new(None),
                completed_at: Mutex::new(None),
                retired_seq: AtomicU64::new(0),
                done: (Mutex::new(false), Condvar::new()),
                handle: Mutex::new(None),
            });
            sessions.insert(scan_id, Arc::clone(&session));
            (session, path)
        };
        let scan_id = session.scan_id.clone();
        // Anything failing before the runner thread exists must release the
        // reserved slot again.
        let abort = |err: AppError| -> AppError {
            self.sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&scan_id);
            err
        };

        let db = ScanDb::create(
            &db_path,
            &NewScan {
                scan_id: scan_id.clone(),
                root_display_path: target.display_path.clone(),
                root_internal_path: target.internal_path.clone(),
                target_kind: target.target_kind,
                profile: target.scan_profile,
                started_at,
                filesystem_type: None,
                volume_identity: None,
            },
        )
        .map_err(abort)?;
        let writer = match ScanWriter::new(db) {
            Ok(w) => w,
            Err(err) => {
                let _ = std::fs::remove_file(&db_path);
                return Err(abort(err));
            }
        };

        let db_file = format!("scans/{}.db", scan_id.as_str());
        let catalog_row = CatalogScan {
            scan_id: scan_id.clone(),
            display_name: display_name.clone(),
            display_path: target.display_path.clone(),
            target_kind: target.target_kind,
            profile: target.scan_profile,
            source: ScanSource::Local,
            state: ScanState::Queued,
            started_at,
            completed_at: None,
            file_count: 0,
            folder_count: 0,
            logical_bytes: 0,
            allocated_bytes: None,
            error_count: 0,
            db_file,
            phase: Some(ScanPhase::Queued),
            heartbeat_at: Some(started_at),
            paused_ms: 0,
            failure: None,
            stale_at: None,
        };
        if let Err(err) = catalog.upsert_scan(&catalog_row) {
            // Never leave an orphan database behind for a scan the catalog
            // does not know about.
            drop(writer);
            let _ = std::fs::remove_file(&db_path);
            return Err(abort(err));
        }
        // The scan is fully registered; recovery may run again from here.
        drop(catalog);

        // Emit `Queued` before the runner thread exists. Emitting after the
        // spawn let the runner reach `Running` first, so a subscriber could see
        // the state sequence out of order — or never see `Queued` at all.
        self.emit(ScanEventKind::State, &session);

        let spawn = {
            let manager = Arc::clone(self);
            let session = Arc::clone(&session);
            thread::Builder::new()
                .name(format!("omnispace-scan-{}", scan_id.as_str()))
                .spawn(move || manager.run_session(session, options, scanner, writer))
        };
        match spawn {
            Ok(handle) => {
                *session
                    .handle
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(handle);
            }
            Err(err) => {
                let failure = AppError::from(err);
                self.complete_session(&session, ScanState::Failed, Some(failure));
                return self.summary(&scan_id);
            }
        }

        Ok(session.summary())
    }

    /// Runner thread body: wait for resources, run the pipeline, persist outcome.
    fn run_session(
        self: Arc<Self>,
        session: Arc<Session>,
        mut options: ScanOptions,
        scanner: Arc<dyn Scanner>,
        writer: ScanWriter,
    ) {
        let manager = Arc::clone(&self);
        let s = Arc::clone(&session);
        let result = catch_unwind(AssertUnwindSafe(move || {
            let kind = s.target.target_kind;
            let requested = manager
                .config
                .workers_for_target(kind, options.worker_budget);
            *s.requested_workers
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = requested;
            // Blocks while the machine is at its concurrency limit: the scan
            // stays `Queued` and holds nothing.
            let grant = match manager.governor.grant(kind, requested, &s.control) {
                Ok(grant) => grant,
                Err(AcquireError::Cancelled) => {
                    // Cancelled while queued: persist an empty, inspectable DB.
                    let outcome = match writer.finalize(ScanState::Cancelled, now_ms()) {
                        Ok(_) => (ScanState::Cancelled, None),
                        Err(e) => (ScanState::Failed, Some(e)),
                    };
                    return outcome;
                }
            };
            let granted = grant.workers();
            options.worker_budget = granted;
            s.hold_grant(grant);
            s.set_waiting(false);
            // A cancel that raced the acquire keeps `Cancelling`.
            if s.state() == ScanState::Queued {
                s.set_state(ScanState::Running);
            }
            manager.emit(ScanEventKind::State, &s);

            let progress = Arc::clone(&s.progress);
            let mut on_progress = |_: &ScanProgress| {
                // The pipeline has just refreshed its counters on this same
                // throttle; copy them into the session so the dashboard and
                // the diagnostics export see a running scan's real queue depth
                // and backpressure instead of zeros (Phase 15 item 4).
                s.adopt_live_metrics();
                manager.heartbeat(&s, false);
                manager.emit(ScanEventKind::Progress, &s);
            };
            let mut on_finalizing = || manager.emit(ScanEventKind::Progress, &s);
            let mut pause = SessionPause {
                manager: &manager,
                session: &s,
                workers: granted,
            };
            let collect_owner = options.collect_owner;
            let PipelineOutcome {
                mut state,
                mut failure,
                metrics,
                ..
            } = run_pipeline(PipelineRun {
                scanner,
                target: s.target.clone(),
                options,
                writer: Box::new(writer),
                control: s.control.clone(),
                config: manager.pipeline_config(kind),
                pause: Some(&mut pause),
                progress: Arc::clone(&progress),
                on_progress: &mut on_progress,
                on_finalizing: &mut on_finalizing,
                now_ms,
            });
            *s.metrics.lock().unwrap_or_else(PoisonError::into_inner) = metrics;

            // Second phase: owner enrichment over the committed rows. It runs
            // on its own budget (PRD FR-402, ARCHITECTURE §12) while the scan
            // keeps its enumeration permits, which are dropped straight after.
            if collect_owner
                && matches!(state, ScanState::Completed | ScanState::CompletedWithErrors)
                && !s.control.is_cancelled()
            {
                progress.update(|p| p.phase = ScanPhase::Enriching);
                manager.emit(ScanEventKind::Progress, &s);
                match manager.run_owner_enrichment(&s, &progress) {
                    Ok(outcome) => {
                        if outcome.errors > 0 {
                            state = ScanState::CompletedWithErrors;
                        }
                    }
                    Err(err) => {
                        // Enumeration data is intact; surface the failure
                        // without discarding the scan.
                        state = ScanState::CompletedWithErrors;
                        failure = Some(err);
                    }
                }
            }
            s.release_grant();
            (state, failure)
        }));
        let (state, failure) = result.unwrap_or_else(|_| {
            (
                ScanState::Failed,
                Some(AppError::internal(
                    "SCAN_PANIC",
                    "The scan stopped unexpectedly",
                )),
            )
        });
        self.complete_session(&session, state, failure);
    }

    fn run_owner_enrichment(
        &self,
        session: &Session,
        progress: &ProgressCell,
    ) -> AppResult<OwnerEnrichmentOutcome> {
        let mut db = ScanDb::open(self.dirs.scan_db(&session.scan_id)?)?;
        // Owner lookups are their own (small) budget: they hit the domain
        // controller, not the disk, so they must not be sized by the
        // enumeration grant.
        let owners = self
            .governor
            .grant_owner(self.config.owner_worker_budget, &session.control)
            .map_err(|AcquireError::Cancelled| {
                AppError::new(
                    ErrorCategory::Operation,
                    "SCAN_CANCELLED",
                    "Owner enrichment was cancelled",
                )
            })?;
        let config = OwnerEnrichmentConfig {
            workers: owners.workers(),
            page_size: self.config.batch_size,
            ..OwnerEnrichmentConfig::default()
        };
        let mut last_emit: Option<Instant> = None;
        let interval = Duration::from_millis(self.config.progress_interval_ms);
        let mut on_progress = |p: &crate::enrichment::OwnerProgress| {
            progress.update(|snap| snap.enriched_nodes = p.nodes_done);
            if last_emit.is_none_or(|t| t.elapsed() >= interval) {
                self.emit(ScanEventKind::Progress, session);
                last_emit = Some(Instant::now());
            }
        };
        let outcome = enrich_owners(
            &mut db,
            self.owner_enricher.as_ref(),
            self.sid_resolver.as_ref(),
            config,
            session.control.cancellation(),
            &mut on_progress,
            now_ms,
        )?;
        drop(owners);
        progress.update(|snap| {
            snap.enriched_nodes = outcome.nodes_visited;
            snap.errors = snap.errors.saturating_add(outcome.errors);
        });
        self.emit(ScanEventKind::Progress, session);
        Ok(outcome)
    }

    /// Persist lifecycle/recovery metadata for a live scan (PRD §12): phase,
    /// heartbeat time and the counters committed so far. Throttled to
    /// `heartbeat_interval_ms` so the shared catalog is touched rarely.
    fn heartbeat(&self, session: &Session, force: bool) {
        let interval = Duration::from_millis(self.config.heartbeat_interval_ms);
        {
            let mut last = session
                .last_heartbeat
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !force && last.is_some_and(|t| t.elapsed() < interval) {
                return;
            }
            *last = Some(Instant::now());
        }
        let now = now_ms();
        let progress = session.progress.snapshot();
        let lifecycle = ScanLifecycle {
            state: session.state(),
            phase: Some(progress.phase),
            heartbeat_at: Some(now),
            paused_ms: session.paused_total_ms(),
            file_count: progress.files_seen,
            folder_count: progress.folders_seen,
            logical_bytes: progress.logical_bytes,
            error_count: progress.errors,
        };
        if self
            .with_catalog(|c| c.update_scan_lifecycle(&session.scan_id, &lifecycle))
            .is_ok()
        {
            *session
                .heartbeat_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(now);
        }
    }

    /// Ask a running scan to park at its next enumeration job boundary.
    ///
    /// Only enumerating scans can be paused: after that there is no producer
    /// left to park, and a request that cannot be honoured is refused rather
    /// than silently accepted.
    pub fn pause(&self, scan_id: &ScanId) -> AppResult<ScanState> {
        let session = self
            .session(scan_id)
            .ok_or_else(|| Self::not_found(scan_id))?;
        let state = session.state();
        if state == ScanState::Paused || session.control.is_pause_requested() {
            return Ok(state);
        }
        if !session.pausable() {
            return Err(AppError::new(
                ErrorCategory::Operation,
                "SCAN_NOT_PAUSABLE",
                "This scan can no longer be paused; it has finished enumerating",
            ));
        }
        session.control.request_pause();
        // Visible immediately as "pausing" while the scanner reaches a
        // boundary; the `paused` state event follows.
        self.emit(ScanEventKind::State, &session);
        Ok(session.state())
    }

    /// Resume a paused scan. It re-queues for the same worker allowance.
    pub fn resume(&self, scan_id: &ScanId) -> AppResult<ScanState> {
        let session = self
            .session(scan_id)
            .ok_or_else(|| Self::not_found(scan_id))?;
        if session.state().is_terminal() {
            return Err(AppError::new(
                ErrorCategory::Operation,
                "SCAN_NOT_PAUSED",
                "This scan has already finished",
            ));
        }
        session.control.request_resume();
        self.emit(ScanEventKind::State, &session);
        Ok(session.state())
    }

    /// Record the terminal state in the session and catalog, emit the final
    /// state event and wake waiters.
    fn complete_session(&self, session: &Session, state: ScanState, failure: Option<AppError>) {
        let completed_at = now_ms();
        // Whatever happened, the scan's resources go back to the global pool.
        session.release_grant();
        session.set_waiting(false);
        *session
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = failure.clone();
        *session
            .completed_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(completed_at);
        // Stamped before the state flips so a pruner that observes a terminal
        // session always sees a non-zero sequence to order it by.
        session.retired_seq.store(
            self.retire_counter.fetch_add(1, Ordering::SeqCst) + 1,
            Ordering::SeqCst,
        );
        session.set_state(state);

        // Catalog row: counters from the database (authoritative), state from
        // the pipeline outcome (a finalize failure keeps `Failed`).
        let catalog_result = self.with_catalog(|catalog| {
            let mut row = match catalog.get_scan(&session.scan_id)? {
                Some(row) => row,
                None => return Ok(()),
            };
            match self
                .dirs
                .scan_db(&session.scan_id)
                .and_then(ScanDb::open_read_only)
                .and_then(|db| db.metadata())
            {
                Ok(meta) => {
                    row.apply_metadata(&meta, allocated_available(&meta));
                }
                Err(_) => {
                    let p = session.progress.snapshot();
                    row.file_count = p.files_seen;
                    row.folder_count = p.folders_seen;
                    row.logical_bytes = p.logical_bytes;
                    row.error_count = p.errors;
                }
            }
            row.state = state;
            row.completed_at = Some(completed_at);
            row.failure = failure.clone();
            row.phase = None;
            row.heartbeat_at = Some(completed_at);
            row.paused_ms = session.paused_total_ms();
            catalog.upsert_scan(&row)
        });
        if let Err(err) = catalog_result {
            // The DB itself carries the terminal state; the catalog is repaired
            // by recovery on next start. Surface via the session failure only
            // if nothing worse happened.
            let mut f = session
                .failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if f.is_none() {
                *f = Some(err);
            }
        }
        self.emit(ScanEventKind::State, session);
        session.mark_done();
    }

    fn emit(&self, kind: ScanEventKind, session: &Session) {
        self.events.scan_event(&ScanEvent {
            kind,
            scan: session.summary(),
        });
    }

    fn with_catalog<T>(&self, f: impl FnOnce(&CatalogDb) -> AppResult<T>) -> AppResult<T> {
        let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
        f(&catalog)
    }

    /// Objects counted by the most recent completed scan of the same path.
    /// Takes the already-held catalog guard: `start_scan` owns it for its whole
    /// critical section (see there).
    fn estimate_objects(catalog: &CatalogDb, display_path: &str) -> Option<u64> {
        let rows = catalog.list_scans().ok()?;
        rows.into_iter()
            .find(|r| {
                r.display_path.eq_ignore_ascii_case(display_path)
                    && matches!(
                        r.state,
                        ScanState::Completed | ScanState::CompletedWithErrors | ScanState::Stale
                    )
            })
            .map(|r| r.file_count + r.folder_count)
    }

    /// Request cancellation. Idempotent for already-terminal scans.
    pub fn cancel(&self, scan_id: &ScanId) -> AppResult<ScanState> {
        let session = self.session(scan_id);
        match session {
            Some(session) => {
                let state = session.state();
                if !state.is_terminal() {
                    session.control.cancel();
                    session.set_state(ScanState::Cancelling);
                    self.emit(ScanEventKind::State, &session);
                    return Ok(ScanState::Cancelling);
                }
                Ok(state)
            }
            None => {
                // Not live: only meaningful if the catalog knows it.
                let row = self.with_catalog(|c| c.get_scan(scan_id))?;
                match row {
                    Some(row) if row.state.is_terminal() => Ok(row.state),
                    Some(_) => Err(AppError::new(
                        ErrorCategory::Operation,
                        "SCAN_NOT_ACTIVE",
                        "This scan is not running in this session (interrupted by a restart)",
                    )),
                    None => Err(Self::not_found(scan_id)),
                }
            }
        }
    }

    /// Cancel every non-terminal session (application shutdown).
    pub fn cancel_all(&self) {
        let ids: Vec<ScanId> = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        for id in ids {
            let _ = self.cancel(&id);
        }
    }

    fn session(&self, scan_id: &ScanId) -> Option<Arc<Session>> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(scan_id)
            .cloned()
    }

    pub fn snapshot(&self, scan_id: &ScanId) -> AppResult<ScanSessionSnapshot> {
        self.session(scan_id)
            .map(|s| s.snapshot())
            .ok_or_else(|| Self::not_found(scan_id))
    }

    /// Registered sessions: every non-terminal one plus the most recently
    /// finished ones. Bounded by `max_registered_scans +
    /// TERMINAL_SESSION_RETENTION`, which is what keeps the diagnostics payload
    /// the UI polls from growing with every scan the process has ever run.
    pub fn list_sessions(&self) -> Vec<ScanSessionSnapshot> {
        let mut out: Vec<_> = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|s| s.snapshot())
            .collect();
        out.sort_by(|a, b| a.scan_id.cmp(&b.scan_id));
        out
    }

    /// Summary for the UI: catalog row overlaid with live progress.
    pub fn summary(&self, scan_id: &ScanId) -> AppResult<ScanSummary> {
        let row = self.with_catalog(|c| c.get_scan(scan_id))?;
        match (row, self.session(scan_id)) {
            (Some(row), Some(session)) => Ok(merge(row, &session)),
            (Some(row), None) => Ok(ScanSummary::from_catalog(row)),
            (None, Some(session)) => Ok(session.summary()),
            (None, None) => Err(Self::not_found(scan_id)),
        }
    }

    /// All catalogued scans (newest first) with live overlays.
    pub fn list_summaries(&self) -> AppResult<Vec<ScanSummary>> {
        let rows = self.with_catalog(|c| c.list_scans())?;
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(rows
            .into_iter()
            .map(|row| match sessions.get(&row.scan_id) {
                Some(session) => merge(row, session),
                None => ScanSummary::from_catalog(row),
            })
            .collect())
    }

    /// Block until the session reaches a terminal state or `timeout` passes.
    /// Returns the final state, or `None` on timeout. Intended for tests and
    /// orderly shutdown.
    pub fn wait(&self, scan_id: &ScanId, timeout: Duration) -> Option<ScanState> {
        let session = self.session(scan_id)?;
        let deadline = Instant::now() + timeout;
        let (lock, cv) = &session.done;
        let mut done = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while !*done {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, _) = cv
                .wait_timeout(done, deadline - now)
                .unwrap_or_else(PoisonError::into_inner);
            done = guard;
        }
        drop(done);
        // Join the runner so the thread is fully retired.
        if let Some(handle) = session
            .handle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
        Some(session.state())
    }

    /// Drop *every* finished session from the in-memory registry (their catalog
    /// rows remain). Returns how many were removed. The retention window is
    /// applied automatically on registration; this is the unconditional sweep,
    /// for shutdown and for tests that want an empty registry.
    pub fn prune_finished(&self) -> usize {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let before = sessions.len();
        sessions.retain(|_, s| !s.state().is_terminal());
        before - sessions.len()
    }

    /// Terminal sessions currently cached. Non-terminal ones are never evicted.
    pub fn retired_count(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .filter(|s| s.state().is_terminal())
            .count()
    }

    fn not_found(scan_id: &ScanId) -> AppError {
        AppError::validation("SCAN_NOT_FOUND", format!("Scan {scan_id} not found"))
    }
}

/// Keep at most `keep` terminal sessions, the most recently retired ones.
/// Returns how many were dropped.
///
/// Dropping a `Session` also drops its `JoinHandle`, which detaches a runner
/// thread that has already returned (`complete_session` is the last thing it
/// does), so nothing is left running and nothing is joined twice.
fn evict_retired_sessions(sessions: &mut HashMap<ScanId, Arc<Session>>, keep: usize) -> usize {
    let mut retired: Vec<(u64, ScanId)> = sessions
        .iter()
        .filter(|(_, s)| s.state().is_terminal())
        .map(|(id, s)| (s.retired_seq.load(Ordering::SeqCst), id.clone()))
        .collect();
    if retired.len() <= keep {
        return 0;
    }
    // Newest first, so `skip(keep)` is exactly the tail to forget.
    retired.sort_unstable_by_key(|(seq, _)| std::cmp::Reverse(*seq));
    let mut removed = 0;
    for (_, scan_id) in retired.into_iter().skip(keep) {
        sessions.remove(&scan_id);
        removed += 1;
    }
    removed
}

/// How often a parked writer thread re-checks the resume/cancel flags.
const PAUSE_POLL: Duration = Duration::from_millis(25);

/// Bridges the pipeline's pause protocol to the session and the governor: the
/// scan gives its concurrency slot and workers back while parked, and queues
/// for the same allowance when the user resumes.
struct SessionPause<'a> {
    manager: &'a Arc<ScanManager>,
    session: &'a Arc<Session>,
    workers: usize,
}

impl PauseCoordinator for SessionPause<'_> {
    fn park(&mut self) -> bool {
        let session = self.session;
        session.release_grant();
        *session
            .paused_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        session.set_state(ScanState::Paused);
        self.manager.heartbeat(session, true);
        self.manager.emit(ScanEventKind::State, session);

        while !session.control.is_cancelled() && !session.control.is_resume_requested() {
            thread::sleep(PAUSE_POLL);
        }
        if let Some(since) = session
            .paused_since
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            *session
                .paused_ms
                .lock()
                .unwrap_or_else(PoisonError::into_inner) += since.elapsed().as_millis() as u64;
        }
        if session.control.is_cancelled() {
            return false;
        }

        // Resuming means queueing again: the enumeration threads are still
        // alive, so the scan needs its full allowance back before they run.
        session.set_state(ScanState::Queued);
        session.set_waiting(true);
        self.manager.emit(ScanEventKind::State, session);
        match self.manager.governor.regrant(
            session.target.target_kind,
            self.workers,
            &session.control,
        ) {
            Ok(grant) => {
                session.hold_grant(grant);
                session.set_waiting(false);
                session.set_state(ScanState::Running);
                self.manager.heartbeat(session, true);
                self.manager.emit(ScanEventKind::State, session);
                true
            }
            Err(AcquireError::Cancelled) => {
                session.set_waiting(false);
                false
            }
        }
    }
}

/// Catalog row + live progress. While the session is active the live counters
/// win; once terminal the catalog (filled from the DB) is authoritative.
fn merge(row: CatalogScan, session: &Session) -> ScanSummary {
    let state = session.state();
    if state.is_terminal() {
        let mut summary = ScanSummary::from_catalog(row);
        summary.state = state;
        if summary.failure.is_none() {
            summary.failure = session
                .failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
        }
        return summary;
    }
    let mut summary = session.summary();
    summary.display_name = row.display_name;
    summary
}
