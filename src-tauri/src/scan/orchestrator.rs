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

use crate::db::{AppDirs, CatalogDb, CatalogScan, NewScan, ScanDb, ScanWriter};
use crate::domain::{
    CancellationToken, ScanId, ScanOptions, ScanPhase, ScanProgress, ScanSource, ScanState,
    ScanTarget,
};
use crate::enrichment::{
    enrich_owners, OwnerEnricher, OwnerEnrichmentConfig, OwnerEnrichmentOutcome, SidResolver,
};
use crate::error::{AppError, AppResult, ErrorCategory};

use super::budget::{AcquireError, WorkerBudget};
use super::config::ScanResourceConfig;
use super::pipeline::{
    run_pipeline, PipelineConfig, PipelineMetrics, PipelineOutcome, PipelineRun, ProgressCell,
};
use super::summary::{allocated_available, ScanEvent, ScanEventKind, ScanSummary};
use super::time::now_ms;
use super::traits::Scanner;

/// Legacy alias kept for callers written against Phase 00.
pub type ScanManagerConfig = ScanResourceConfig;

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

/// Bounded, serialisable view of a live session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSessionSnapshot {
    pub scan_id: ScanId,
    pub target: ScanTarget,
    pub state: ScanState,
    pub progress: ScanProgress,
    pub metrics: PipelineMetrics,
    /// Worker permits currently held (0 while queued or after completion).
    pub workers: usize,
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
    cancellation: CancellationToken,
    progress: Arc<ProgressCell>,
    state: Mutex<ScanState>,
    metrics: Mutex<PipelineMetrics>,
    workers: Mutex<usize>,
    failure: Mutex<Option<AppError>>,
    completed_at: Mutex<Option<i64>>,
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

    fn snapshot(&self) -> ScanSessionSnapshot {
        ScanSessionSnapshot {
            scan_id: self.scan_id.clone(),
            target: self.target.clone(),
            state: self.state(),
            progress: self.progress.snapshot(),
            metrics: *self.metrics.lock().unwrap_or_else(PoisonError::into_inner),
            workers: *self.workers.lock().unwrap_or_else(PoisonError::into_inner),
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
            failure: self
                .failure
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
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
    budget: WorkerBudget,
    dirs: AppDirs,
    catalog: Arc<Mutex<CatalogDb>>,
    events: Arc<dyn ScanEventSink>,
    sessions: Mutex<HashMap<ScanId, Arc<Session>>>,
    id_counter: AtomicU64,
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
            .field("budget_available", &self.budget.available())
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
            budget: WorkerBudget::new(config.global_worker_budget),
            config,
            dirs,
            catalog,
            events,
            sessions: Mutex::new(HashMap::new()),
            id_counter: AtomicU64::new(0),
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

    pub fn budget(&self) -> &WorkerBudget {
        &self.budget
    }

    pub fn dirs(&self) -> &AppDirs {
        &self.dirs
    }

    pub fn catalog(&self) -> &Arc<Mutex<CatalogDb>> {
        &self.catalog
    }

    fn pipeline_config(&self) -> PipelineConfig {
        PipelineConfig {
            batch_size: self.config.batch_size,
            queue_capacity_batches: self.config.queue_capacity_batches,
            progress_interval: Duration::from_millis(self.config.progress_interval_ms),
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
    /// Returns immediately with the `Queued` summary.
    pub fn start_scan(self: &Arc<Self>, req: StartScan) -> AppResult<ScanSummary> {
        let StartScan {
            target,
            options,
            display_name,
            scanner,
        } = req;
        let started_at = now_ms();
        let estimated_objects = self.estimate_objects(&target.display_path);

        // Reserve the slot, the id and the session under the sessions lock so
        // two callers cannot both pass the concurrency check.
        let (session, db_path) = {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            let active = sessions
                .values()
                .filter(|s| !s.state().is_terminal())
                .count();
            if active >= self.config.max_concurrent_scans {
                return Err(AppError::new(
                    ErrorCategory::Operation,
                    "SCAN_LIMIT_REACHED",
                    format!(
                        "At most {} scans may run concurrently",
                        self.config.max_concurrent_scans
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
                cancellation: CancellationToken::new(),
                progress: ProgressCell::new(ScanPhase::Queued),
                state: Mutex::new(ScanState::Queued),
                metrics: Mutex::new(PipelineMetrics::default()),
                workers: Mutex::new(0),
                failure: Mutex::new(None),
                completed_at: Mutex::new(None),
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
            failure: None,
        };
        if let Err(err) = self.with_catalog(|c| c.upsert_scan(&catalog_row)) {
            // Never leave an orphan database behind for a scan the catalog
            // does not know about.
            drop(writer);
            let _ = std::fs::remove_file(&db_path);
            return Err(abort(err));
        }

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

        self.emit(ScanEventKind::State, &session);
        Ok(session.summary())
    }

    /// Runner thread body: acquire budget, run the pipeline, persist outcome.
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
            let requested = manager.config.workers_for(options.worker_budget);
            let permit = match manager.budget.acquire(requested, &s.cancellation) {
                Ok(p) => p,
                Err(AcquireError::Cancelled) => {
                    // Cancelled while queued: persist an empty, inspectable DB.
                    let outcome = match writer.finalize(ScanState::Cancelled, now_ms()) {
                        Ok(_) => (ScanState::Cancelled, None),
                        Err(e) => (ScanState::Failed, Some(e)),
                    };
                    return outcome;
                }
            };
            options.worker_budget = permit.count();
            *s.workers.lock().unwrap_or_else(PoisonError::into_inner) = permit.count();
            // A cancel that raced the acquire keeps `Cancelling`.
            if s.state() == ScanState::Queued {
                s.set_state(ScanState::Running);
            }
            manager.emit(ScanEventKind::State, &s);

            let progress = Arc::clone(&s.progress);
            let mut on_progress = |_: &ScanProgress| manager.emit(ScanEventKind::Progress, &s);
            let mut on_finalizing = || manager.emit(ScanEventKind::Progress, &s);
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
                cancellation: s.cancellation.clone(),
                config: manager.pipeline_config(),
                progress: Arc::clone(&progress),
                on_progress: &mut on_progress,
                on_finalizing: &mut on_finalizing,
                now_ms,
            });
            *s.metrics.lock().unwrap_or_else(PoisonError::into_inner) = metrics;

            // Second phase: owner enrichment over the committed rows, still
            // holding the scan's worker permits (PRD FR-402, ARCHITECTURE §12).
            if collect_owner
                && matches!(state, ScanState::Completed | ScanState::CompletedWithErrors)
                && !s.cancellation.is_cancelled()
            {
                progress.update(|p| p.phase = ScanPhase::Enriching);
                manager.emit(ScanEventKind::Progress, &s);
                match manager.run_owner_enrichment(&s, permit.count(), &progress) {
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
            drop(permit);
            *s.workers.lock().unwrap_or_else(PoisonError::into_inner) = 0;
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
        workers: usize,
        progress: &ProgressCell,
    ) -> AppResult<OwnerEnrichmentOutcome> {
        let mut db = ScanDb::open(self.dirs.scan_db(&session.scan_id)?)?;
        let config = OwnerEnrichmentConfig {
            workers,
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
            &session.cancellation,
            &mut on_progress,
            now_ms,
        )?;
        progress.update(|snap| {
            snap.enriched_nodes = outcome.nodes_visited;
            snap.errors = snap.errors.saturating_add(outcome.errors);
        });
        self.emit(ScanEventKind::Progress, session);
        Ok(outcome)
    }

    /// Record the terminal state in the session and catalog, emit the final
    /// state event and wake waiters.
    fn complete_session(&self, session: &Session, state: ScanState, failure: Option<AppError>) {
        let completed_at = now_ms();
        *session
            .workers
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = 0;
        *session
            .failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = failure.clone();
        *session
            .completed_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(completed_at);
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
    fn estimate_objects(&self, display_path: &str) -> Option<u64> {
        let rows = self.with_catalog(|c| c.list_scans()).ok()?;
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
                    session.cancellation.cancel();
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

    /// Live sessions only (queued/running/finished in this process).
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

    /// Drop finished sessions from the in-memory registry (their catalog rows
    /// remain). Returns how many were removed.
    pub fn prune_finished(&self) -> usize {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let before = sessions.len();
        sessions.retain(|_, s| !s.state().is_terminal());
        before - sessions.len()
    }

    fn not_found(scan_id: &ScanId) -> AppError {
        AppError::validation("SCAN_NOT_FOUND", format!("Scan {scan_id} not found"))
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
