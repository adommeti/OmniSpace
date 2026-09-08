//! Duplicate-run orchestration (PRD FR-800, ARCHITECTURE.md §15).
//!
//! One run at a time, on its own thread, driving the four stages in order:
//!
//! ```text
//! A candidates  size histogram per scope -> colliding size classes
//! B fingerprint head/tail sample, only where it can save a full read
//! C hash        SHA-256 of the whole file
//! D verify      byte-for-byte, high-assurance mode only
//! ```
//!
//! Reads are performed by a fixed pool of scoped threads sized from the
//! duplicate resource config; a run touching a network scope uses the network
//! budget. Every stage checks the cancellation token between batches, and the
//! run database keeps whatever was confirmed before a stop.
//!
//! The engine never decides which member of a group should go: it produces
//! evidence, not recommendations (PRD FR-805).

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::db::{AppDirs, CatalogDb, CatalogDuplicateRun};
use crate::domain::{
    CancellationToken, DuplicateFailureKind, DuplicatePhase, DuplicateProgress, DuplicateRunId,
    DuplicateRunState, NodeId, ScanId,
};
use crate::error::{AppError, AppResult};
use crate::scan::config::is_network_target;
use crate::scan::time::now_ms;

use super::api::{
    DuplicateEvent, DuplicateEventKind, DuplicateEventSink, DuplicateRunSummary,
    DuplicateSessionSnapshot,
};
use super::candidates::{self, ScopeInput};
use super::config::{DuplicateResourceConfig, DuplicateRunConfig, HASH_ALGORITHM};
use super::hash::{self, Expected, Side};
use super::store::{DuplicateRunDb, FailureRow, HashTask, ScopeRow};

/// Content hashing saturates a disk long before it saturates a CPU, and two
/// runs would only make each other slower while doubling the failure surface.
pub const MAX_ACTIVE_RUNS: usize = 1;
/// Size classes examined per stage-B page.
const SIZE_CLASS_PAGE: usize = 256;
/// Confirmed classes examined per stage-D page.
const CONFIRMED_PAGE: usize = 256;

/// A live run.
///
/// Its presence in `DuplicateManager::sessions` *is* the running state: while
/// a session exists, `decorate` reports Running regardless of what the
/// catalog row says, and `delete` refuses on the same map. With one source of
/// truth, a run reads as finished only once nothing can refuse on its behalf.
#[derive(Debug)]
struct Session {
    cancel: CancellationToken,
    phase: Mutex<DuplicatePhase>,
    progress: Mutex<DuplicateProgress>,
    workers: usize,
}

/// How one pass of `verify_class_once` over a confirmed class ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClassOutcome {
    /// Every member was compared against a healthy reference.
    Done,
    Cancelled,
    /// The reference itself failed; the class must be retried against the
    /// next surviving member.
    ReferenceFailed,
}

impl Session {
    fn snapshot(&self) -> DuplicateSessionSnapshot {
        DuplicateSessionSnapshot {
            phase: *self.phase.lock().unwrap_or_else(PoisonError::into_inner),
            progress: *self.progress.lock().unwrap_or_else(PoisonError::into_inner),
            workers: self.workers,
        }
    }
}

/// Owns the live run (if any) and the catalog rows of finished ones.
pub struct DuplicateManager {
    config: DuplicateResourceConfig,
    dirs: AppDirs,
    catalog: Arc<Mutex<CatalogDb>>,
    events: Arc<dyn DuplicateEventSink>,
    sessions: Mutex<HashMap<DuplicateRunId, Arc<Session>>>,
    counter: AtomicU64,
}

impl std::fmt::Debug for DuplicateManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DuplicateManager")
            .field("config", &self.config)
            .finish()
    }
}

impl DuplicateManager {
    pub fn new(
        config: DuplicateResourceConfig,
        dirs: AppDirs,
        catalog: Arc<Mutex<CatalogDb>>,
        events: Arc<dyn DuplicateEventSink>,
    ) -> Self {
        Self {
            config: config.validated(),
            dirs,
            catalog,
            events,
            sessions: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
        }
    }

    pub fn config(&self) -> &DuplicateResourceConfig {
        &self.config
    }

    fn sessions(&self) -> std::sync::MutexGuard<'_, HashMap<DuplicateRunId, Arc<Session>>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn catalog(&self) -> std::sync::MutexGuard<'_, CatalogDb> {
        self.catalog.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_run_id(&self) -> DuplicateRunId {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        DuplicateRunId::new(format!("dup-{:x}-{:03x}", now_ms(), n & 0xfff))
    }

    /// Validate, register and start a run. Returns as soon as the run is
    /// registered; progress arrives through the event sink.
    pub fn start(self: &Arc<Self>, config: DuplicateRunConfig) -> AppResult<DuplicateRunSummary> {
        let config = config.validated()?;
        let scopes = self.resolve_scopes(&config)?;
        let run_id = self.next_run_id();
        let db_path = self.dirs.duplicate_run_db(&run_id)?;

        let mut sessions = self.sessions();
        let active = sessions.len();
        if active >= MAX_ACTIVE_RUNS {
            return Err(AppError::validation(
                "DUPLICATE_RUN_IN_PROGRESS",
                "A duplicate analysis is already running; cancel it before starting another",
            ));
        }
        let any_network = scopes.iter().any(|s| s.network);
        let workers = self
            .config
            .workers_for(config.performance_preset, any_network);
        let scope_rows: Vec<ScopeRow> = scopes
            .iter()
            .map(|s| ScopeRow {
                scan_id: s.scan_id.clone(),
                node_id: s.node_id,
                display_path: s.display_path.clone(),
                network: s.network,
            })
            .collect();
        let started_at = now_ms();
        DuplicateRunDb::create(&db_path, &run_id, &config, &scope_rows, started_at)?;

        let row = CatalogDuplicateRun {
            run_id: run_id.clone(),
            state: DuplicateRunState::Running,
            started_at,
            completed_at: None,
            scope_summary: scope_summary(&scope_rows),
            scope_count: scope_rows.len() as u64,
            min_size_bytes: config.min_size_bytes,
            verify_bytes: config.verify_bytes,
            algorithm: HASH_ALGORITHM.to_string(),
            progress: DuplicateProgress::default(),
            db_file: relative_db_file(&run_id),
            failure: None,
        };
        self.catalog().upsert_duplicate_run(&row)?;

        let session = Arc::new(Session {
            cancel: CancellationToken::new(),
            phase: Mutex::new(DuplicatePhase::Candidates),
            progress: Mutex::new(DuplicateProgress::default()),
            workers,
        });
        sessions.insert(run_id.clone(), Arc::clone(&session));
        drop(sessions);

        let manager = Arc::clone(self);
        let thread_run_id = run_id.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("omnispace-dup-{}", run_id.as_str()))
            .spawn(move || {
                manager.run_to_completion(thread_run_id, config, scopes, session, db_path);
            });
        if let Err(e) = spawned {
            let failure = AppError::internal(
                "DUPLICATE_THREAD_SPAWN_FAILED",
                "Could not start the duplicate analysis",
            )
            .with_details(e.to_string());
            self.mark_failed(&run_id, failure.clone());
            return Err(failure);
        }
        self.emit(DuplicateEventKind::State, &run_id);
        self.summary(&run_id)
    }

    pub fn cancel(&self, run_id: &DuplicateRunId) -> AppResult<()> {
        crate::db::paths::validate_duplicate_run_id(run_id)?;
        if let Some(session) = self.sessions().get(run_id) {
            session.cancel.cancel();
            return Ok(());
        }
        // Cancelling a finished run is a no-op, not an error, but an unknown
        // one is worth reporting.
        self.catalog()
            .get_duplicate_run(run_id)?
            .map(|_| ())
            .ok_or_else(run_not_found)
    }

    pub fn summary(&self, run_id: &DuplicateRunId) -> AppResult<DuplicateRunSummary> {
        crate::db::paths::validate_duplicate_run_id(run_id)?;
        // Bind the row so the catalog guard drops here: `decorate` takes the
        // sessions lock, and `retire` holds sessions across the catalog. Fold
        // these two statements into one expression and the guards nest the
        // other way round, which deadlocks against a finishing run.
        let row = self
            .catalog()
            .get_duplicate_run(run_id)?
            .ok_or_else(run_not_found)?;
        Ok(self.decorate(row))
    }

    pub fn list(&self) -> AppResult<Vec<DuplicateRunSummary>> {
        // Bound separately for the lock-order reason in `summary`.
        let rows = self.catalog().list_duplicate_runs()?;
        Ok(rows.into_iter().map(|row| self.decorate(row)).collect())
    }

    /// Remove a finished run: catalog row and result database.
    pub fn delete(&self, run_id: &DuplicateRunId) -> AppResult<()> {
        crate::db::paths::validate_duplicate_run_id(run_id)?;
        if self.sessions().contains_key(run_id) {
            return Err(AppError::validation(
                "DUPLICATE_RUN_ACTIVE",
                "Cancel the analysis before deleting it",
            ));
        }
        let path = self.dirs.duplicate_run_db(run_id)?;
        let removed = self.catalog().remove_duplicate_run(run_id)?;
        if !removed {
            return Err(run_not_found());
        }
        if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| AppError::from(e).with_path(path.to_string_lossy().into_owned()))?;
        }
        Ok(())
    }

    /// Read-only handle to a run's results.
    pub fn open_results(&self, run_id: &DuplicateRunId) -> AppResult<DuplicateRunDb> {
        crate::db::paths::validate_duplicate_run_id(run_id)?;
        if self.catalog().get_duplicate_run(run_id)?.is_none() {
            return Err(run_not_found());
        }
        DuplicateRunDb::open_read_only(self.dirs.duplicate_run_db(run_id)?)
    }

    fn decorate(&self, row: CatalogDuplicateRun) -> DuplicateRunSummary {
        let sessions = self.sessions();
        match sessions.get(&row.run_id) {
            Some(session) => {
                let snapshot = session.snapshot();
                DuplicateRunSummary {
                    run: CatalogDuplicateRun {
                        // A terminal catalog row may already exist while the
                        // session is being retired; reporting it here would
                        // let a caller see Completed and still be refused by
                        // `delete` with DUPLICATE_RUN_ACTIVE (issue #65). Hide
                        // the whole terminal triple, not just the state: a
                        // completed_at or failure left over from that row
                        // would otherwise leak alongside a Running state
                        // (issue #80).
                        state: DuplicateRunState::Running,
                        completed_at: None,
                        failure: None,
                        progress: snapshot.progress,
                        ..row
                    },
                    phase: Some(snapshot.phase),
                }
            }
            None => DuplicateRunSummary::from_catalog(row),
        }
    }

    fn emit(&self, kind: DuplicateEventKind, run_id: &DuplicateRunId) {
        if let Ok(summary) = self.summary(run_id) {
            self.events.emit(DuplicateEvent {
                kind,
                run_id: run_id.clone(),
                summary,
            });
        }
    }

    fn mark_failed(&self, run_id: &DuplicateRunId, failure: AppError) {
        self.retire(run_id, |row| {
            row.state = DuplicateRunState::Failed;
            row.completed_at = Some(now_ms());
            row.failure = Some(failure);
        });
    }

    /// Publish a run's terminal catalog row and retire its session, as one
    /// step. The only place a session leaves the map, and the only place a
    /// terminal `duplicates://state` event is emitted.
    ///
    /// The two halves must not drift apart. `decorate` reports Running while a
    /// session exists, so the terminal row has to land first or a caller could
    /// see Completed and still be refused by `delete` (issue #65); do it the
    /// other way round and a run is briefly ownerless with a Running row,
    /// which `delete` accepts and `start` does not count against
    /// MAX_ACTIVE_RUNS. Holding the sessions lock across both makes the
    /// half-retired state unobservable in either direction, so the order of
    /// the lines below cannot be got wrong by a later edit (issue #79).
    ///
    /// Nested sessions-then-catalog, the same order `start` takes. Nothing may
    /// hold the catalog and then reach a duplicate session — note that the
    /// scan orchestrator documents the opposite order for *its* session map,
    /// so a recovery pass written by analogy with it would deadlock here.
    /// `finish` runs under both guards: it must only touch the row it is
    /// given, never call back into the manager.
    ///
    /// The event is built from the row `finish` just wrote and sent only
    /// after both guards drop — never by re-reading the catalog through
    /// `summary`/`emit`, which could find the row already deleted by a
    /// subscriber reacting to this very event (issue #81).
    fn retire(&self, run_id: &DuplicateRunId, finish: impl FnOnce(&mut CatalogDuplicateRun)) {
        let retired = {
            let mut sessions = self.sessions();
            let retired = {
                let catalog = self.catalog();
                // Read-modify-write under one guard: a run deleted while it
                // was finishing stays deleted rather than being resurrected
                // here.
                match catalog.get_duplicate_run(run_id) {
                    Ok(Some(mut row)) => {
                        finish(&mut row);
                        let _ = catalog.upsert_duplicate_run(&row);
                        Some(row)
                    }
                    _ => None,
                }
            };
            sessions.remove(run_id);
            retired
        };
        if let Some(row) = retired {
            self.events.emit(DuplicateEvent {
                kind: DuplicateEventKind::State,
                run_id: run_id.clone(),
                summary: DuplicateRunSummary::from_catalog(row),
            });
        }
    }

    /// Turn requested scopes into everything stage A needs, refusing anything
    /// that cannot be analysed before a run is registered.
    fn resolve_scopes(&self, config: &DuplicateRunConfig) -> AppResult<Vec<ScopeInput>> {
        let mut out = Vec::with_capacity(config.scopes.len());
        // Folder scopes already accepted on this scan, with their ancestor
        // chain, so a later folder can be checked against every earlier one
        // without re-reading the scan database.
        let mut subtrees: Vec<(ScanId, NodeId, Vec<NodeId>)> = Vec::new();
        for scope in &config.scopes {
            let row = {
                let catalog = self.catalog();
                catalog.get_scan(&scope.scan_id)?.ok_or_else(|| {
                    AppError::validation("SCAN_NOT_FOUND", "No such scan")
                        .with_details(scope.scan_id.to_string())
                })?
            };
            if !row.state.is_terminal() {
                return Err(AppError::validation(
                    "SCAN_NOT_READY",
                    "Wait for the scan to finish before analysing it for duplicates",
                )
                .with_details(row.display_name.clone()));
            }
            let db = crate::db::ScanDb::open_read_only(self.dirs.scan_db(&scope.scan_id)?)?;
            let meta = db.metadata()?;
            let display_path = match scope.node_id {
                Some(node_id) => node_display_path(&db, node_id)?,
                None => meta.root_display_path.clone(),
            };
            if let Some(node_id) = scope.node_id {
                let ancestors = ancestor_ids(&db, node_id)?;
                if subtrees.iter().any(|(scan, other, other_ancestors)| {
                    *scan == scope.scan_id
                        && (ancestors.contains(other) || other_ancestors.contains(&node_id))
                }) {
                    return Err(super::config::overlapping_scopes());
                }
                subtrees.push((scope.scan_id.clone(), node_id, ancestors));
            }
            out.push(ScopeInput {
                scan_id: scope.scan_id.clone(),
                node_id: scope.node_id,
                display_path,
                root_display_path: meta.root_display_path.clone(),
                root_internal_path: meta.root_internal_path.clone(),
                volume: meta
                    .volume_identity
                    .clone()
                    .unwrap_or_else(|| scope.scan_id.to_string()),
                network: is_network_target(meta.target_kind),
                aggregates_ready: meta.aggregates_ready,
            });
        }
        Ok(out)
    }

    // ----- the run itself --------------------------------------------------

    fn run_to_completion(
        self: Arc<Self>,
        run_id: DuplicateRunId,
        config: DuplicateRunConfig,
        scopes: Vec<ScopeInput>,
        session: Arc<Session>,
        db_path: std::path::PathBuf,
    ) {
        let outcome = self.execute(&run_id, &config, &scopes, &session, &db_path);
        let cancelled = session.cancel.is_cancelled();
        let progress = *session
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let (state, failure) = match outcome {
            Ok(()) if cancelled => (DuplicateRunState::Cancelled, None),
            Ok(()) if progress.failure_count > 0 => (DuplicateRunState::CompletedWithErrors, None),
            Ok(()) => (DuplicateRunState::Completed, None),
            Err(e) => (DuplicateRunState::Failed, Some(e)),
        };
        let completed_at = now_ms();
        if let Ok(db) = DuplicateRunDb::open(&db_path) {
            let _ = db.finish(state, Some(completed_at));
        }
        // Until this returns the run still reads as Running, because
        // `decorate` overlays Running while the session exists and
        // `delete`/`cancel` key off the same map. So the first moment any
        // observer, polling or reacting to the event `retire` emits, can see
        // a terminal state is also the first moment `delete` accepts.
        // `retire` announces the terminal row on `duplicates://state` itself,
        // from the row it wrote, so the event cannot be lost to a delete
        // racing the announcement (issue #81).
        self.retire(&run_id, |row| {
            row.state = state;
            row.completed_at = Some(completed_at);
            row.progress = progress;
            row.failure = failure;
        });
    }

    fn execute(
        &self,
        run_id: &DuplicateRunId,
        config: &DuplicateRunConfig,
        scopes: &[ScopeInput],
        session: &Arc<Session>,
        db_path: &Path,
    ) -> AppResult<()> {
        let mut run = DuplicateRunDb::open(db_path)?;
        let cancel = session.cancel.clone();
        let mut tracker = ProgressTracker::new(self.config.progress_interval_ms);

        // ---- stage A ------------------------------------------------------
        self.set_phase(session, DuplicatePhase::Candidates);
        for scope in scopes {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let scan = crate::db::ScanDb::open_read_only(self.dirs.scan_db(&scope.scan_id)?)?;
            candidates::collect_size_histogram(
                &mut run,
                &scan,
                scope,
                config.min_size_bytes,
                &cancel,
            )?;
        }
        run.prune_singleton_sizes()?;
        for scope in scopes {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let scan = crate::db::ScanDb::open_read_only(self.dirs.scan_db(&scope.scan_id)?)?;
            let tally = candidates::collect_candidates(
                &mut run,
                &scan,
                scope,
                self.config.batch_size,
                &cancel,
            )?;
            self.bump(session, |p| {
                p.candidate_files += tally.files;
                p.candidate_bytes = p.candidate_bytes.saturating_add(tally.bytes);
            });
            self.publish(run_id, session, &run, &mut tracker, false);
        }
        // A size class can lose members to a subtree filter; drop what is left
        // alone before a single byte is read.
        run.prune_singleton_candidates()?;

        // ---- stage B ------------------------------------------------------
        if config.fingerprint && !cancel.is_cancelled() {
            self.set_phase(session, DuplicatePhase::Fingerprinting);
            self.fingerprint_stage(run_id, config, session, &mut run, &mut tracker)?;
            run.exclude_unique_fingerprints()?;
        }

        // ---- stage C ------------------------------------------------------
        if !cancel.is_cancelled() {
            self.set_phase(session, DuplicatePhase::Hashing);
            self.hash_stage(run_id, session, &mut run, &mut tracker)?;
            run.exclude_unique_hashes()?;
        }

        // ---- stage D ------------------------------------------------------
        let mut verified = false;
        if config.verify_bytes && !cancel.is_cancelled() {
            self.set_phase(session, DuplicatePhase::Verifying);
            verified = self.verify_stage(run_id, session, &mut run, &mut tracker)?;
            run.exclude_unique_hashes()?;
        }

        // ---- results ------------------------------------------------------
        self.set_phase(session, DuplicatePhase::Grouping);
        run.build_groups(verified)?;
        run.refresh_result_counters()?;
        let stored = run.counters()?;
        self.bump(session, |p| {
            p.group_count = stored.group_count;
            p.duplicate_files = stored.duplicate_files;
            p.redundant_bytes = stored.redundant_bytes;
            p.failure_count = stored.failure_count;
        });
        self.publish(run_id, session, &run, &mut tracker, true);
        Ok(())
    }

    fn fingerprint_stage(
        &self,
        run_id: &DuplicateRunId,
        config: &DuplicateRunConfig,
        session: &Arc<Session>,
        run: &mut DuplicateRunDb,
        tracker: &mut ProgressTracker,
    ) -> AppResult<()> {
        let block = self.config.fingerprint_block_bytes;
        let mut after_size = 0u64;
        loop {
            if session.cancel.is_cancelled() {
                return Ok(());
            }
            let classes = run.pending_size_classes(after_size, SIZE_CLASS_PAGE)?;
            let Some(last) = classes.last().copied() else {
                return Ok(());
            };
            after_size = last.size;
            for class in classes {
                if !config.fingerprint_worthwhile(class.size, class.members, block) {
                    continue;
                }
                let mut after_id = 0i64;
                loop {
                    if session.cancel.is_cancelled() {
                        return Ok(());
                    }
                    let tasks =
                        run.pending_tasks_for_size(class.size, after_id, self.config.batch_size)?;
                    let Some(last_task) = tasks.last() else { break };
                    after_id = last_task.candidate_id;
                    let results = self.read_batch(session, &tasks, Stage::Fingerprint(block));
                    self.apply(run_id, session, run, tracker, results, false)?;
                }
            }
        }
    }

    fn hash_stage(
        &self,
        run_id: &DuplicateRunId,
        session: &Arc<Session>,
        run: &mut DuplicateRunDb,
        tracker: &mut ProgressTracker,
    ) -> AppResult<()> {
        let mut after_id = 0i64;
        loop {
            if session.cancel.is_cancelled() {
                return Ok(());
            }
            let tasks = run.pending_tasks(after_id, self.config.batch_size)?;
            let Some(last) = tasks.last() else {
                return Ok(());
            };
            after_id = last.candidate_id;
            let results = self.read_batch(session, &tasks, Stage::Content);
            self.apply(run_id, session, run, tracker, results, true)?;
        }
    }

    /// Stage D. Every member is compared against the first member of its class;
    /// a mismatch drops that member rather than the group.
    ///
    /// Returns whether every confirmed class was drained. `execute` uses this
    /// (rather than assuming completion) to decide whether `build_groups` may
    /// stamp its groups verified -- a cancel partway through must not.
    fn verify_stage(
        &self,
        run_id: &DuplicateRunId,
        session: &Arc<Session>,
        run: &mut DuplicateRunDb,
        tracker: &mut ProgressTracker,
    ) -> AppResult<bool> {
        let mut after: Option<(u64, String)> = None;
        loop {
            if session.cancel.is_cancelled() {
                return Ok(false);
            }
            let keys = run.confirmed_keys(
                after.as_ref().map(|(size, hash)| (*size, hash.as_str())),
                CONFIRMED_PAGE,
            )?;
            let Some(last) = keys.last().cloned() else {
                return Ok(true);
            };
            after = Some(last);
            for (size, hash) in keys {
                if session.cancel.is_cancelled() {
                    return Ok(false);
                }
                if !self.verify_class(run_id, session, run, tracker, size, &hash)? {
                    return Ok(false);
                }
            }
        }
    }

    /// Stage D for one confirmed size/hash class, one page of members at a time.
    ///
    /// A hash class is as crowded as the filesystem makes it, so neither the
    /// member list nor the failure list may be held whole: both are capped at
    /// `batch_size` rows, the same bound the hashing stages already page by.
    /// The reference is the first member of the first page. When the
    /// reference itself turns out to be the broken file, `verify_class`
    /// restarts against the next survivor rather than blaming every member
    /// compared against it.
    ///
    /// Returns whether this class was fully compared -- `false` on a cancel.
    /// `verify_stage` uses this to decide whether stage D as a whole finished,
    /// which is what `build_groups` is allowed to stamp verified.
    fn verify_class(
        &self,
        run_id: &DuplicateRunId,
        session: &Arc<Session>,
        run: &mut DuplicateRunDb,
        tracker: &mut ProgressTracker,
        size: u64,
        hash: &str,
    ) -> AppResult<bool> {
        loop {
            match self.verify_class_once(run_id, session, run, tracker, size, hash)? {
                ClassOutcome::Done => return Ok(true),
                ClassOutcome::Cancelled => return Ok(false),
                ClassOutcome::ReferenceFailed => continue,
            }
        }
    }

    /// One pass over a confirmed class against a single reference (the first
    /// surviving member). Stops early -- without touching any member's
    /// status -- when the reference itself fails, so `verify_class` can
    /// restart against the next survivor instead of wrongly blaming members
    /// that never actually differed from a healthy reference.
    fn verify_class_once(
        &self,
        run_id: &DuplicateRunId,
        session: &Arc<Session>,
        run: &mut DuplicateRunDb,
        tracker: &mut ProgressTracker,
        size: u64,
        hash: &str,
    ) -> AppResult<ClassOutcome> {
        let page = self.config.batch_size.max(1);
        let mut members = run.confirmed_members(size, hash, None, page)?;
        let Some(reference) = members.first().cloned() else {
            return Ok(ClassOutcome::Done);
        };
        let reference_expected = Expected {
            size: reference.size,
            modified_at: reference.modified_at,
        };
        // The reference is not compared against itself; every later page is
        // compared in full.
        let mut skip_reference = true;
        loop {
            let Some(last_id) = members.last().map(|m| m.candidate_id) else {
                return Ok(ClassOutcome::Done);
            };
            let exhausted = members.len() < page;
            let compared = if skip_reference {
                &members[1..]
            } else {
                &members[..]
            };
            skip_reference = false;

            let mut failures = Vec::new();
            let mut bytes = 0u64;
            let mut cancelled = false;
            let mut reference_failed = false;
            for member in compared {
                if session.cancel.is_cancelled() {
                    cancelled = true;
                    break;
                }
                let outcome = hash::bytes_equal(
                    Path::new(&reference.internal_path),
                    reference_expected,
                    Path::new(&member.internal_path),
                    Expected {
                        size: member.size,
                        modified_at: member.modified_at,
                    },
                    self.config.read_buffer_bytes,
                    &session.cancel,
                );
                match outcome {
                    Err(stopped) => {
                        bytes += stopped.bytes_read;
                        cancelled = true;
                        break;
                    }
                    Ok(Ok((true, read))) => bytes += read,
                    Ok(Ok((false, read))) => {
                        bytes += read;
                        failures.push((
                            member.candidate_id,
                            failure_row(
                                member,
                                DuplicateFailureKind::VerifyMismatch,
                                None,
                                "Bytes differ from the other members despite an equal hash",
                            ),
                        ));
                    }
                    Ok(Err((Side::Right, failure))) => {
                        bytes += failure.bytes_read;
                        failures.push((
                            member.candidate_id,
                            failure_row(member, failure.kind, failure.os_code, &failure.message),
                        ));
                    }
                    Ok(Err((Side::Left, failure))) => {
                        // The reference broke, not this member: blame the
                        // reference once and stop comparing against it.
                        bytes += failure.bytes_read;
                        failures.push((
                            reference.candidate_id,
                            failure_row(
                                &reference,
                                failure.kind,
                                failure.os_code,
                                &failure.message,
                            ),
                        ));
                        reference_failed = true;
                        break;
                    }
                }
            }
            let failed = failures.len() as u64;
            if !failures.is_empty() {
                run.record_failures(&failures)?;
            }
            self.bump(session, |p| {
                p.bytes_read = p.bytes_read.saturating_add(bytes);
                p.failure_count += failed;
            });
            self.publish(run_id, session, run, tracker, false);
            if cancelled {
                return Ok(ClassOutcome::Cancelled);
            }
            if reference_failed {
                return Ok(ClassOutcome::ReferenceFailed);
            }
            if exhausted {
                return Ok(ClassOutcome::Done);
            }
            members = run.confirmed_members(size, hash, Some(last_id), page)?;
        }
    }

    /// Run one batch of reads across the pool. Bounded: the batch is already
    /// sized by `batch_size`, and exactly `workers` threads exist at a time.
    fn read_batch(
        &self,
        session: &Arc<Session>,
        tasks: &[HashTask],
        stage: Stage,
    ) -> Vec<(usize, ReadResult)> {
        let workers = session.workers.max(1).min(tasks.len().max(1));
        let next = AtomicU64::new(0);
        let collected = Mutex::new(Vec::with_capacity(tasks.len()));
        let buffer_bytes = self.config.read_buffer_bytes;
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let mut buf = vec![0u8; buffer_bytes];
                    let mut local = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed) as usize;
                        let Some(task) = tasks.get(index) else { break };
                        if session.cancel.is_cancelled() {
                            break;
                        }
                        local.push((index, read_one(task, stage, &mut buf, &session.cancel)));
                    }
                    collected
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .extend(local);
                });
            }
        });
        collected
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Write one batch's outcomes: digests, failures and counters.
    fn apply(
        &self,
        run_id: &DuplicateRunId,
        session: &Arc<Session>,
        run: &mut DuplicateRunDb,
        tracker: &mut ProgressTracker,
        results: Vec<(usize, ReadResult)>,
        content_stage: bool,
    ) -> AppResult<()> {
        let mut digests = Vec::new();
        let mut failures = Vec::new();
        let mut bytes = 0u64;
        for (_, result) in results {
            bytes = bytes.saturating_add(result.bytes_read);
            match result.outcome {
                Outcome::Digest(id, digest) => digests.push((id, digest)),
                Outcome::Failed(id, row) => failures.push((id, row)),
                Outcome::Cancelled => {}
            }
        }
        let hashed = digests.len() as u64;
        let failed = failures.len() as u64;
        if !digests.is_empty() {
            if content_stage {
                run.set_content_hashes(&digests)?;
            } else {
                run.set_fingerprints(&digests)?;
            }
        }
        if !failures.is_empty() {
            run.record_failures(&failures)?;
        }
        self.bump(session, |p| {
            p.bytes_read = p.bytes_read.saturating_add(bytes);
            p.failure_count += failed;
            if content_stage {
                p.hashed_files += hashed;
            }
        });
        self.publish(run_id, session, run, tracker, false);
        Ok(())
    }

    fn set_phase(&self, session: &Arc<Session>, phase: DuplicatePhase) {
        *session.phase.lock().unwrap_or_else(PoisonError::into_inner) = phase;
    }

    fn bump<F: FnOnce(&mut DuplicateProgress)>(&self, session: &Arc<Session>, f: F) {
        let mut progress = session
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        f(&mut progress);
    }

    /// Persist counters and emit an event, throttled unless `force`.
    fn publish(
        &self,
        run_id: &DuplicateRunId,
        session: &Arc<Session>,
        run: &DuplicateRunDb,
        tracker: &mut ProgressTracker,
        force: bool,
    ) {
        if !force && !tracker.should_emit(now_ms()) {
            return;
        }
        let progress = *session
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let _ = run.set_counters(&progress);
        let _ = self.catalog().update_duplicate_run_progress(
            run_id,
            DuplicateRunState::Running,
            &progress,
        );
        self.emit(DuplicateEventKind::Progress, run_id);
    }
}

#[derive(Debug, Clone, Copy)]
enum Stage {
    Fingerprint(usize),
    Content,
}

#[derive(Debug)]
enum Outcome {
    Digest(i64, String),
    Failed(i64, FailureRow),
    Cancelled,
}

#[derive(Debug)]
struct ReadResult {
    bytes_read: u64,
    outcome: Outcome,
}

fn read_one(
    task: &HashTask,
    stage: Stage,
    buf: &mut [u8],
    cancel: &CancellationToken,
) -> ReadResult {
    let path = Path::new(&task.internal_path);
    let expected = Expected {
        size: task.size,
        modified_at: task.modified_at,
    };
    let result = match stage {
        Stage::Fingerprint(block) => hash::fingerprint(path, expected, block, buf, cancel),
        Stage::Content => hash::content_hash(path, expected, buf, cancel),
    };
    match result {
        Err(cancelled) => ReadResult {
            bytes_read: cancelled.bytes_read,
            outcome: Outcome::Cancelled,
        },
        Ok(Ok(outcome)) => ReadResult {
            bytes_read: outcome.bytes_read,
            outcome: Outcome::Digest(task.candidate_id, outcome.digest),
        },
        Ok(Err(failure)) => ReadResult {
            bytes_read: failure.bytes_read,
            outcome: Outcome::Failed(
                task.candidate_id,
                failure_row(task, failure.kind, failure.os_code, &failure.message),
            ),
        },
    }
}

fn failure_row(
    task: &HashTask,
    kind: DuplicateFailureKind,
    os_code: Option<i32>,
    message: &str,
) -> FailureRow {
    FailureRow {
        scan_id: task.scan_id.clone(),
        node_id: Some(task.node_id),
        display_path: task.display_path.clone(),
        kind,
        os_code,
        message: message.to_string(),
    }
}

/// Throttles progress writes/events to the configured interval.
#[derive(Debug)]
struct ProgressTracker {
    interval_ms: u64,
    last_ms: u64,
}

impl ProgressTracker {
    fn new(interval_ms: u64) -> Self {
        Self {
            interval_ms,
            last_ms: 0,
        }
    }

    fn should_emit(&mut self, now: i64) -> bool {
        let now = u64::try_from(now).unwrap_or(0);
        if now.saturating_sub(self.last_ms) < self.interval_ms {
            return false;
        }
        self.last_ms = now;
        true
    }
}

fn scope_summary(scopes: &[ScopeRow]) -> String {
    scopes
        .iter()
        .map(|s| s.display_path.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

fn relative_db_file(run_id: &DuplicateRunId) -> String {
    format!("duplicates/{}.db", run_id.as_str())
}

fn run_not_found() -> AppError {
    AppError::validation("DUPLICATE_RUN_NOT_FOUND", "No such duplicate run")
}

/// Ids of every ancestor directory of `node_id`, nearest first, excluding
/// `node_id` itself. Bounded by `MAX_ANCESTRY_DEPTH` so a hostile scan
/// database with a parent cycle cannot spin.
fn ancestor_ids(db: &crate::db::ScanDb, node_id: NodeId) -> AppResult<Vec<NodeId>> {
    let sql = format!(
        "WITH RECURSIVE up(id, hop) AS (
            SELECT parent_id, 0 FROM nodes WHERE id = ?1
            UNION ALL
            SELECT n.parent_id, up.hop + 1 FROM nodes n
            JOIN up ON n.id = up.id
            WHERE up.hop < {}
         )
         SELECT id FROM up WHERE id IS NOT NULL",
        crate::query::MAX_ANCESTRY_DEPTH
    );
    let mut stmt = db.connection().prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params![node_id.0], |r| {
        r.get::<_, i64>(0).map(NodeId)
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn node_display_path(db: &crate::db::ScanDb, node_id: NodeId) -> AppResult<String> {
    let path: Option<String> = db
        .connection()
        .query_row(
            "SELECT display_path FROM nodes WHERE id = ?1 AND object_type = 1",
            rusqlite::params![node_id.0],
            |r| r.get(0),
        )
        .ok();
    path.ok_or_else(|| {
        AppError::validation(
            "DUPLICATE_SCOPE_NOT_FOUND",
            "The selected folder is not a directory in that scan",
        )
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::duplicates::store::CandidateRow;
    use crate::query::PageRequest;

    #[test]
    fn progress_is_throttled_to_the_configured_interval() {
        let mut tracker = ProgressTracker::new(250);
        assert!(tracker.should_emit(1_000));
        assert!(!tracker.should_emit(1_100));
        assert!(tracker.should_emit(1_250));
    }

    #[test]
    fn scope_summary_lists_every_root() {
        let scopes = vec![
            ScopeRow {
                scan_id: ScanId::new("a"),
                node_id: None,
                display_path: "D:\\Data".into(),
                network: false,
            },
            ScopeRow {
                scan_id: ScanId::new("b"),
                node_id: Some(NodeId(4)),
                display_path: "\\\\fs01\\eng".into(),
                network: true,
            },
        ];
        assert_eq!(scope_summary(&scopes), "D:\\Data; \\\\fs01\\eng");
    }

    #[test]
    fn run_db_paths_stay_under_the_duplicates_directory() {
        assert_eq!(
            relative_db_file(&DuplicateRunId::new("dup-1")),
            "duplicates/dup-1.db"
        );
    }

    /// A manager over an empty temporary app directory.
    fn manager() -> (tempfile::TempDir, Arc<DuplicateManager>) {
        manager_with(Arc::new(crate::duplicates::api::NoopDuplicateEvents))
    }

    /// Same, but with the caller's event sink wired in.
    fn manager_with(
        events: Arc<dyn DuplicateEventSink>,
    ) -> (tempfile::TempDir, Arc<DuplicateManager>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
        dirs.ensure().expect("app dirs");
        let catalog = Arc::new(Mutex::new(
            CatalogDb::open(dirs.catalog_db()).expect("catalog"),
        ));
        let manager = Arc::new(DuplicateManager::new(
            DuplicateResourceConfig::default(),
            dirs,
            catalog,
            events,
        ));
        (tmp, manager)
    }

    fn catalog_row(run_id: &DuplicateRunId, state: DuplicateRunState) -> CatalogDuplicateRun {
        CatalogDuplicateRun {
            run_id: run_id.clone(),
            state,
            started_at: 1,
            completed_at: state.is_terminal().then_some(2),
            scope_summary: "root".into(),
            scope_count: 1,
            min_size_bytes: 1,
            verify_bytes: false,
            algorithm: HASH_ALGORITHM.to_string(),
            progress: DuplicateProgress::default(),
            db_file: relative_db_file(run_id),
            failure: None,
        }
    }

    fn live_session() -> Arc<Session> {
        Arc::new(Session {
            cancel: CancellationToken::new(),
            phase: Mutex::new(DuplicatePhase::Hashing),
            progress: Mutex::new(DuplicateProgress::default()),
            workers: 1,
        })
    }

    /// A run database holding `paths` as one hashed class (same size, same
    /// hash), as if stages A-C already finished.
    fn hashed_class_db(
        manager: &DuplicateManager,
        run_id: &DuplicateRunId,
        config: &DuplicateRunConfig,
        paths: &[std::path::PathBuf],
    ) -> std::path::PathBuf {
        let db_path = manager.dirs.duplicate_run_db(run_id).unwrap();
        let mut run = DuplicateRunDb::create(&db_path, run_id, config, &[], 0).unwrap();
        let rows: Vec<CandidateRow> = paths
            .iter()
            .enumerate()
            .map(|(i, p)| CandidateRow {
                scan_id: ScanId::new("s1"),
                node_id: NodeId(i as i64 + 1),
                size: std::fs::metadata(p).unwrap().len(),
                display_path: p.to_string_lossy().into_owned(),
                internal_path: p.to_string_lossy().into_owned(),
                modified_at: None,
                owner_sid: None,
                identity_key: None,
                network: false,
            })
            .collect();
        run.insert_candidates(&rows).unwrap();
        let ids: Vec<(i64, String)> = run
            .pending_tasks(0, rows.len())
            .unwrap()
            .into_iter()
            .map(|t| (t.candidate_id, "cafe".repeat(16)))
            .collect();
        run.set_content_hashes(&ids).unwrap();
        db_path // `run` drops here so execute() can reopen the file
    }

    /// Issue #65: `run_to_completion` upserts the terminal catalog row before
    /// retiring the session, and `delete` refuses while the session exists.
    /// Observers must therefore keep reporting Running until retirement — a
    /// caller who sees a terminal state must never be refused a delete.
    #[test]
    fn a_run_never_reads_terminal_while_delete_would_refuse() {
        let (_tmp, manager) = manager();
        let run_id = DuplicateRunId::new("dup-65");
        manager
            .catalog()
            .upsert_duplicate_run(&catalog_row(&run_id, DuplicateRunState::Completed))
            .expect("terminal row");

        // The window inside run_to_completion: terminal row written, session
        // not yet retired.
        manager.sessions().insert(run_id.clone(), live_session());

        let summary = manager.summary(&run_id).expect("summary");
        assert_eq!(
            summary.run.state,
            DuplicateRunState::Running,
            "a run whose delete would be refused must still read as Running"
        );
        let listed = manager.list().expect("list");
        assert_eq!(listed[0].run.state, DuplicateRunState::Running);
        let err = manager
            .delete(&run_id)
            .expect_err("delete must refuse while the session exists");
        assert_eq!(err.code, "DUPLICATE_RUN_ACTIVE");

        // Session retired: the terminal state becomes visible and delete
        // accepts it at once.
        manager.sessions().remove(&run_id);
        let summary = manager.summary(&run_id).expect("summary");
        assert_eq!(summary.run.state, DuplicateRunState::Completed);
        manager
            .delete(&run_id)
            .expect("a run seen as terminal must be deletable");
    }

    /// Issue #79: the terminal row and the session removal are one step, so no
    /// caller can observe a run that has no session and a Running row — which
    /// `delete` would accept and `start` would not count against
    /// MAX_ACTIVE_RUNS. `mark_failed` retires the session itself rather than
    /// leaving that to its caller.
    #[test]
    fn a_run_that_fails_to_start_is_never_left_running_without_a_session() {
        let (_tmp, manager) = manager();
        let run_id = DuplicateRunId::new("dup-79");
        manager
            .catalog()
            .upsert_duplicate_run(&catalog_row(&run_id, DuplicateRunState::Running))
            .expect("running row");
        manager.sessions().insert(run_id.clone(), live_session());

        manager.mark_failed(
            &run_id,
            AppError::internal("DUPLICATE_THREAD_SPAWN_FAILED", "could not start"),
        );

        assert!(
            !manager.sessions().contains_key(&run_id),
            "the session must be retired with the terminal row, not after it"
        );
        let summary = manager.summary(&run_id).expect("summary");
        assert_eq!(summary.run.state, DuplicateRunState::Failed);
        assert!(summary.run.failure.is_some(), "the failure is recorded");
        manager
            .delete(&run_id)
            .expect("a failed run is deletable at once");
    }

    /// A sink that deletes a run the instant its terminal `State` event
    /// arrives, the way a subscriber reacting to `duplicates://state` would.
    #[derive(Default)]
    struct DeleteOnTerminal {
        manager: std::sync::OnceLock<std::sync::Weak<DuplicateManager>>,
        seen: Mutex<Vec<(DuplicateEvent, Result<(), String>)>>,
    }

    impl DuplicateEventSink for DeleteOnTerminal {
        fn emit(&self, event: DuplicateEvent) {
            if event.kind != DuplicateEventKind::State || !event.summary.run.state.is_terminal() {
                return;
            }
            let Some(manager) = self.manager.get().and_then(std::sync::Weak::upgrade) else {
                return;
            };
            let result = manager.delete(&event.run_id).map_err(|e| e.code);
            self.seen.lock().unwrap().push((event, result));
        }
    }

    /// Issue #81: `retire` builds and emits the terminal `duplicates://state`
    /// event itself, from the row it just wrote, instead of leaving
    /// `run_to_completion` to re-read the catalog afterwards. A subscriber
    /// that deletes the run the instant it sees the event (a realistic
    /// reaction to a terminal state) must never race the event out of
    /// existence.
    #[test]
    fn the_terminal_event_survives_a_delete_issued_from_inside_the_sink() {
        let sink = Arc::new(DeleteOnTerminal::default());
        let (_tmp, manager) = manager_with(Arc::clone(&sink) as Arc<dyn DuplicateEventSink>);
        sink.manager
            .set(Arc::downgrade(&manager))
            .expect("set once");

        let run_id = DuplicateRunId::new("dup-81");
        manager
            .catalog()
            .upsert_duplicate_run(&catalog_row(&run_id, DuplicateRunState::Running))
            .expect("running row");
        manager.sessions().insert(run_id.clone(), live_session());

        manager.retire(&run_id, |row| {
            row.state = DuplicateRunState::Completed;
            row.completed_at = Some(2);
        });

        let seen = sink.seen.lock().unwrap();
        assert_eq!(
            seen.len(),
            1,
            "the terminal event must be emitted exactly once"
        );
        let (event, delete_result) = &seen[0];
        assert_eq!(event.kind, DuplicateEventKind::State);
        assert_eq!(event.run_id, run_id);
        assert_eq!(event.summary.run.state, DuplicateRunState::Completed);
        assert_eq!(event.summary.run.completed_at, Some(2));
        assert!(event.summary.phase.is_none());
        assert_eq!(
            delete_result,
            &Ok(()),
            "a subscriber acting on the terminal event is never refused"
        );
        drop(seen);

        let err = manager.summary(&run_id).expect_err("run was deleted");
        assert_eq!(err.code, "DUPLICATE_RUN_NOT_FOUND");
        assert!(!manager.sessions().contains_key(&run_id));
    }

    /// Issue #80: while a session exists, `decorate` must hide the terminal
    /// row *entirely*, not just its state — a caller must never see Running
    /// alongside a `completed_at` or a `failure` that belongs to a row the
    /// session has not actually let go of yet. In production `retire` holds
    /// the sessions guard across the terminal write and the removal, so this
    /// exact row shape cannot arise from a real run; the test builds it by
    /// hand (as the #65 test does) to pin `decorate`'s contract regardless.
    #[test]
    fn a_live_session_hides_the_terminal_row_entirely() {
        let (_tmp, manager) = manager();
        let run_id = DuplicateRunId::new("dup-80");
        let mut row = catalog_row(&run_id, DuplicateRunState::Failed);
        row.failure = Some(AppError::internal("DUPLICATE_IO", "boom"));
        manager
            .catalog()
            .upsert_duplicate_run(&row)
            .expect("terminal row");
        manager.sessions().insert(run_id.clone(), live_session());

        let summary = manager.summary(&run_id).expect("summary");
        assert_eq!(summary.run.state, DuplicateRunState::Running);
        assert!(summary.run.completed_at.is_none());
        assert!(summary.run.failure.is_none());
        assert_eq!(summary.phase, Some(DuplicatePhase::Hashing));

        let listed = manager.list().expect("list");
        assert_eq!(listed[0].run.state, DuplicateRunState::Running);
        assert!(listed[0].run.completed_at.is_none());
        assert!(listed[0].run.failure.is_none());

        manager.sessions().remove(&run_id);
        let summary = manager.summary(&run_id).expect("summary");
        assert_eq!(summary.run.state, DuplicateRunState::Failed);
        assert_eq!(summary.run.completed_at, Some(2));
        assert!(summary.run.failure.is_some());
    }

    /// Issue #88: a cancel landing during stage B, C, or partway through D
    /// must not fall through to `build_groups(true)` -- only a run that
    /// actually finished stage D may stamp its groups verified.
    #[test]
    fn a_cancelled_run_never_stamps_groups_verified_when_stage_d_did_not_run() {
        let (tmp, manager) = manager();
        let content = vec![0u8; 4096];
        let path_a = tmp.path().join("a.bin");
        let path_b = tmp.path().join("b.bin");
        std::fs::write(&path_a, &content).unwrap();
        std::fs::write(&path_b, &content).unwrap();

        let config = DuplicateRunConfig {
            verify_bytes: true,
            ..DuplicateRunConfig::default()
        };
        let run_id = DuplicateRunId::new("dup-88");
        let db_path = hashed_class_db(&manager, &run_id, &config, &[path_a, path_b]);

        let session = live_session();
        session.cancel.cancel();
        manager
            .execute(&run_id, &config, &[], &session, &db_path)
            .unwrap();

        let run = DuplicateRunDb::open_read_only(&db_path).unwrap();
        let page = run
            .list_groups(PageRequest {
                offset: 0,
                limit: 10,
            })
            .unwrap();
        assert_eq!(
            page.items.len(),
            1,
            "hash evidence collected before the cancel must be kept"
        );
        assert!(
            !page.items[0].verified,
            "a cancelled run must never stamp a group verified when stage D did not run"
        );
    }

    /// Issue #88: `verify_stage` must report whether it actually drained
    /// every confirmed class, so `execute` knows whether stage D finished.
    #[test]
    fn verify_stage_reports_whether_it_drained_the_confirmed_classes() {
        let (tmp, manager) = manager();
        let content = vec![0u8; 4096];
        let path_a = tmp.path().join("a.bin");
        let path_b = tmp.path().join("b.bin");
        std::fs::write(&path_a, &content).unwrap();
        std::fs::write(&path_b, &content).unwrap();

        let config = DuplicateRunConfig {
            verify_bytes: true,
            ..DuplicateRunConfig::default()
        };
        let run_id = DuplicateRunId::new("dup-88b");
        let db_path = hashed_class_db(&manager, &run_id, &config, &[path_a, path_b]);

        let cancelled_session = live_session();
        cancelled_session.cancel.cancel();
        {
            let mut run = DuplicateRunDb::open(&db_path).unwrap();
            let mut tracker = ProgressTracker::new(250);
            let drained = manager
                .verify_stage(&run_id, &cancelled_session, &mut run, &mut tracker)
                .unwrap();
            assert!(!drained, "a pre-cancelled session must not report draining");
        }

        let session = live_session();
        let mut run = DuplicateRunDb::open(&db_path).unwrap();
        let mut tracker = ProgressTracker::new(250);
        let drained = manager
            .verify_stage(&run_id, &session, &mut run, &mut tracker)
            .unwrap();
        assert!(
            drained,
            "an uninterrupted stage D over identical files must report draining"
        );
    }

    /// Issue #89: when the reference file itself is the one that changed, the
    /// rest of the class must still be grouped and verified -- the failure
    /// belongs to the reference, not to every healthy member compared
    /// against it.
    #[test]
    fn a_changed_reference_is_blamed_itself_and_the_rest_of_the_class_still_groups() {
        let (tmp, manager) = manager();
        let content = vec![0u8; 4096];
        let paths: Vec<_> = ["f0.bin", "f1.bin", "f2.bin"]
            .iter()
            .map(|name| {
                let path = tmp.path().join(name);
                std::fs::write(&path, &content).unwrap();
                path
            })
            .collect();

        let config = DuplicateRunConfig {
            verify_bytes: true,
            ..DuplicateRunConfig::default()
        };
        let run_id = DuplicateRunId::new("dup-89");
        let db_path = hashed_class_db(&manager, &run_id, &config, &paths);

        // Truncate the reference (candidate id 1, ordered first) after
        // stages A-C ran -- as if it changed between hashing and verifying.
        std::fs::write(&paths[0], b"short").unwrap();

        let session = live_session();
        manager
            .execute(&run_id, &config, &[], &session, &db_path)
            .unwrap();

        let run = DuplicateRunDb::open_read_only(&db_path).unwrap();
        let failures = run
            .list_failures(PageRequest {
                offset: 0,
                limit: 10,
            })
            .unwrap();
        assert_eq!(
            failures.items.len(),
            1,
            "only the reference itself is blamed, not the healthy members"
        );
        assert_eq!(failures.items[0].display_path, paths[0].to_string_lossy());
        assert_eq!(failures.items[0].kind, DuplicateFailureKind::Changed);
        assert!(failures.items[0].message.contains("Size changed"));

        let groups = run
            .list_groups(PageRequest {
                offset: 0,
                limit: 10,
            })
            .unwrap();
        assert_eq!(groups.items.len(), 1);
        assert_eq!(groups.items[0].member_count, 2);
        assert!(groups.items[0].verified);

        let files = run
            .list_group_files(
                groups.items[0].group_id,
                PageRequest {
                    offset: 0,
                    limit: 10,
                },
            )
            .unwrap();
        assert!(
            !files
                .items
                .iter()
                .any(|f| f.display_path == paths[0].to_string_lossy()),
            "the changed reference must not appear in the surviving group"
        );
    }
}
