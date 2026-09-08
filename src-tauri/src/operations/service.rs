//! The file-operation service: preview, confirm, execute, journal, invalidate.
//!
//! The flow is fixed (ARCHITECTURE.md §16) and every step is separate on
//! purpose:
//!
//! 1. the UI builds a typed plan from a selection;
//! 2. [`OperationManager::preview`] resolves it against the scan databases and
//!    answers with counts, destinations, collisions and warnings — touching
//!    nothing;
//! 3. the user confirms;
//! 4. [`OperationManager::execute`] revalidates *every* item against the live
//!    filesystem immediately before mutating it, and skips whatever moved;
//! 5. each item and the batch are journaled;
//! 6. the scans the operation invalidated are marked stale.
//!
//! One operation runs at a time. These are destructive, user-initiated actions
//! on a shared filesystem; running two batches concurrently would make the
//! collision and revalidation answers depend on the interleaving.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use crate::db::{AppDirs, CatalogDb, CatalogOperation, CatalogOperationItem, OperationItemResult};
use crate::domain::{
    CancellationToken, CollisionPolicy, DuplicateRunId, ItemIssue, ItemOutcome, ObjectType,
    OperationId, OperationKind, OperationProgress, OperationState, ScanId,
};
use crate::duplicates::DuplicateManager;
use crate::error::{AppError, AppResult};
use crate::locations::VolumeKind;
use crate::query::{Page, PageRequest};
use crate::scan::time::now_ms;

use super::api::{
    OperationCapabilities, OperationEvent, OperationEventKind, OperationEventSink, OperationRecord,
};
use super::archive::ArchiveBuilder;
use super::fsops::{self, FileMutator};
use super::plan::{
    resolve_items, GroupKey, OperationPlan, OperationPreview, PreviewItem, Recoverability,
    ResolvedItem, MAX_ITEMS_PER_OPERATION, PREVIEW_SAMPLE,
};
use super::quarantine;
use super::recycle::{self, RecycleBin};
use super::validate::{self, Rejection};

/// Destructive batches are serialised. See the module note.
pub const MAX_ACTIVE_OPERATIONS: usize = 1;
/// Previews the user has not acted on yet. Old ones fall off the back.
const MAX_PREPARED: usize = 8;
/// How long an unconfirmed preview is kept.
///
/// `MAX_PREPARED` bounds the *count*, which is not the same as bounding the
/// retention: a `Prepared` holds up to `MAX_ITEMS_PER_OPERATION` resolved
/// items, each carrying four owned strings and a `PathBuf`, and dismissing the
/// confirmation dialog told the backend nothing. Eight abandoned previews of a
/// large selection therefore sat in memory for the life of the process on
/// behalf of an action the user had visibly declined.
///
/// Thirty minutes is chosen against the one case that a shorter window would
/// break: a confirmation dialog left open while the user reads the warnings
/// and checks a path. Expiring underneath them turns a confirm click into
/// `OPERATION_NOT_PREVIEWED`, which is recoverable but is a worse outcome than
/// holding the memory a while longer.
///
/// This is the backstop, not the primary path: [`OperationManager::discard`]
/// drops a preview the moment the confirmation dialog is dismissed. The TTL is
/// what covers the dismissals that never reach the backend -- a closed window,
/// a reloaded webview, a frontend that failed mid-flight.
const PREPARED_TTL_MS: i64 = 30 * 60 * 1_000;
/// Minimum spacing between two progress events for one operation.
const PROGRESS_INTERVAL_MS: u128 = 250;
/// Items per journal write.
const JOURNAL_BATCH: usize = 50;

/// A previewed plan waiting for confirmation.
struct Prepared {
    /// When `preview` built it, for [`PREPARED_TTL_MS`].
    prepared_at: i64,
    operation_id: OperationId,
    plan: OperationPlan,
    items: Vec<ResolvedItem>,
    preview: OperationPreview,
}

/// A running batch.
///
/// Its presence in `OperationManager::sessions` *is* the running state. It
/// carries no state of its own on purpose: a terminal state kept here while
/// the entry was still in the map let `get` report Completed to a caller whom
/// `delete` then refused with OPERATION_RUNNING. With one source of truth,
/// an operation reads as finished only once nothing can refuse on its behalf.
/// While the entry is in the map, `get`/`list` hide the whole terminal
/// triple of the catalog row (state, completed_at, failure), not only the
/// state, so a caller can never see Running next to a completion time or a
/// failure that belongs to a row not yet actually retired (issue #80).
struct Session {
    cancel: CancellationToken,
    progress: Mutex<OperationProgress>,
}

impl Session {
    fn progress(&self) -> OperationProgress {
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct OperationManager {
    dirs: AppDirs,
    catalog: Arc<Mutex<CatalogDb>>,
    duplicates: Arc<DuplicateManager>,
    events: Arc<dyn OperationEventSink>,
    mutator: Arc<dyn FileMutator>,
    prepared: Mutex<VecDeque<Prepared>>,
    sessions: Mutex<HashMap<OperationId, Arc<Session>>>,
    counter: AtomicU64,
}

impl std::fmt::Debug for OperationManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OperationManager")
            .field("backend", &self.mutator.name())
            .finish()
    }
}

impl OperationManager {
    pub fn new(
        dirs: AppDirs,
        catalog: Arc<Mutex<CatalogDb>>,
        duplicates: Arc<DuplicateManager>,
        events: Arc<dyn OperationEventSink>,
    ) -> Self {
        Self::with_mutator(dirs, catalog, duplicates, events, super::default_mutator())
    }

    pub fn with_mutator(
        dirs: AppDirs,
        catalog: Arc<Mutex<CatalogDb>>,
        duplicates: Arc<DuplicateManager>,
        events: Arc<dyn OperationEventSink>,
        mutator: Arc<dyn FileMutator>,
    ) -> Self {
        Self {
            dirs,
            catalog,
            duplicates,
            events,
            mutator,
            prepared: Mutex::new(VecDeque::new()),
            sessions: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
        }
    }

    fn catalog(&self) -> MutexGuard<'_, CatalogDb> {
        self.catalog.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn capabilities(&self, for_path: Option<&str>) -> OperationCapabilities {
        OperationCapabilities {
            recycle_bin: self.mutator.supports_recycle(),
            backend: self.mutator.name().to_string(),
            max_items: MAX_ITEMS_PER_OPERATION as u64,
            suggested_quarantine_root: for_path.map(quarantine::suggested_root),
        }
    }

    // ----- preview ---------------------------------------------------------

    /// Resolve and describe a plan without touching anything.
    pub fn preview(&self, plan: OperationPlan) -> AppResult<OperationPreview> {
        self.preview_at(plan, now_ms())
    }

    /// [`Self::preview`] with the clock supplied rather than read.
    ///
    /// The same seam `ElevationManager::start` and the scan pipeline use: an
    /// answer that depends on the time is not testable if each call re-reads
    /// `SystemTime::now()`. Retention ([`PREPARED_TTL_MS`]) is such an answer.
    pub fn preview_at(&self, plan: OperationPlan, now: i64) -> AppResult<OperationPreview> {
        let plan = plan.validated()?;
        let mut items = {
            let catalog = self.catalog();
            resolve_items(&self.dirs, &catalog, &plan)?
        };
        // catalog guard dropped above; see group_member_counts for why that
        // ordering matters.
        let member_counts = self.group_member_counts(&plan)?;
        let operation_id =
            super::plan::new_operation_id(self.counter.fetch_add(1, Ordering::SeqCst), now);
        assign_destinations(&plan, &mut items, now, &recycle::platform_drive_kind)?;
        let preview = self.describe(&operation_id, &plan, &items, &member_counts);

        let mut prepared = self.prepared.lock().unwrap_or_else(PoisonError::into_inner);
        expire_prepared(&mut prepared, now);
        while prepared.len() >= MAX_PREPARED {
            prepared.pop_front();
        }
        prepared.push_back(Prepared {
            prepared_at: now,
            operation_id,
            plan,
            items,
            preview: preview.clone(),
        });
        Ok(preview)
    }

    /// Drop a preview the user walked away from, at the moment they walk away.
    ///
    /// [`PREPARED_TTL_MS`] bounds how long an abandoned preview can sit in
    /// memory; this ends it as soon as the confirmation dialog is dismissed,
    /// which is the point at which the user has told us they do not want it.
    /// The TTL stays as the backstop for the dismissals that never report
    /// back -- a closed window, a reloaded webview, a frontend that failed
    /// mid-flight.
    ///
    /// Deliberately infallible and idempotent. It is called from a dialog
    /// close handler, which also fires on paths where the preview is already
    /// gone (confirmed, expired, pushed off the back by `MAX_PREPARED`).
    /// Reporting "no such preview" there would turn ordinary cleanup into an
    /// error the user sees, for a request whose postcondition -- this preview
    /// is not retained -- already holds.
    pub fn discard(&self, operation_id: &OperationId) {
        let mut prepared = self.prepared.lock().unwrap_or_else(PoisonError::into_inner);
        prepared.retain(|p| p.operation_id != *operation_id);
    }

    /// True member count for every (run, group) the plan names, from the run
    /// databases. An unknown run or group refuses the preview: a plan naming
    /// a group that does not exist is a stale or hostile client, not a
    /// warning to drop quietly.
    ///
    /// LOCK ORDER: `DuplicateManager::open_results` takes the catalog mutex --
    /// the same `Arc<Mutex<CatalogDb>>` this manager locks in `catalog()` --
    /// and `std::sync::Mutex` is not re-entrant. Callers must hold no catalog
    /// guard; `preview_at` drops its guard at the end of the `resolve_items`
    /// block before calling here.
    /// `file_operations::preview_reads_group_membership_from_the_run_store`
    /// runs both managers over one catalog and would deadlock if this moved.
    fn group_member_counts(&self, plan: &OperationPlan) -> AppResult<BTreeMap<GroupKey, u64>> {
        let mut by_run: BTreeMap<&DuplicateRunId, BTreeSet<i64>> = BTreeMap::new();
        for group in &plan.groups {
            by_run
                .entry(&group.run_id)
                .or_default()
                .insert(group.group_id);
        }
        let mut counts = BTreeMap::new();
        for (run_id, group_ids) in by_run {
            let db = self.duplicates.open_results(run_id)?;
            for group_id in group_ids {
                let count = db.group_member_count(group_id)?;
                counts.insert((run_id.clone(), group_id), count);
            }
        }
        Ok(counts)
    }

    fn describe(
        &self,
        operation_id: &OperationId,
        plan: &OperationPlan,
        items: &[ResolvedItem],
        member_counts: &BTreeMap<GroupKey, u64>,
    ) -> OperationPreview {
        let mut collisions = 0;
        let mut missing = 0;
        let mut unsupported = 0;
        let mut directory_count = 0;
        let mut total_bytes = 0u64;
        let mut scan_ids: Vec<ScanId> = Vec::new();
        for item in items {
            total_bytes = total_bytes.saturating_add(item.size);
            if item.object_type == ObjectType::Directory {
                directory_count += 1;
            }
            match item.issue {
                Some(ItemIssue::Collision) => collisions += 1,
                Some(ItemIssue::Missing) => missing += 1,
                Some(ItemIssue::Unsupported) => unsupported += 1,
                _ => {}
            }
            if !scan_ids.contains(&item.scan_id) {
                scan_ids.push(item.scan_id.clone());
            }
        }

        let network = items
            .iter()
            .any(|i| quarantine::share_of(&i.display_path).is_some())
            || plan
                .kind
                .destination()
                .is_some_and(|d| quarantine::share_of(d).is_some());

        let mut warnings = Vec::new();
        if missing > 0 {
            warnings.push(format!(
                "{missing} selected item(s) are no longer where the scan found them"
            ));
        }
        if collisions > 0 {
            warnings.push(match plan.collision_policy {
                CollisionPolicy::Skip => {
                    format!(
                        "{collisions} destination name(s) are already taken and will be left alone"
                    )
                }
                CollisionPolicy::KeepBoth => {
                    format!("{collisions} item(s) will be written under a new name")
                }
                CollisionPolicy::Overwrite => {
                    format!("{collisions} existing item(s) will be replaced")
                }
            });
        }
        match &plan.kind {
            OperationKind::Recycle if !self.mutator.supports_recycle() => warnings.push(
                "This platform has no Recycle Bin. Quarantine and permanent delete are separate \
                 choices."
                    .into(),
            ),
            OperationKind::Recycle if network => warnings.push(
                "Network locations have no Recycle Bin; those items will be refused rather than \
                 deleted."
                    .into(),
            ),
            OperationKind::PermanentDelete => warnings.push(
                "Permanently deleted items cannot be restored by OmniSpace or by Windows.".into(),
            ),
            OperationKind::Quarantine { quarantine_root } => {
                let off_share = items
                    .iter()
                    .any(|i| !quarantine::same_share(&i.display_path, quarantine_root));
                if off_share {
                    warnings.push(
                        "The quarantine folder is not on the same share as every item, so those \
                         items are copied across the network rather than moved on the server."
                            .into(),
                    );
                }
            }
            _ => {}
        }
        if unsupported > 0 {
            warnings.push(format!(
                "{unsupported} item(s) cannot take part in this operation"
            ));
        }
        let every_copy = plan.fully_selected_groups(member_counts);
        if plan.kind.removes_originals() && every_copy > 0 {
            warnings.push(every_copy_selected_warning(every_copy));
        }

        OperationPreview {
            operation_id: operation_id.clone(),
            kind: plan.kind.clone(),
            collision_policy: plan.collision_policy,
            item_count: items.len() as u64,
            directory_count,
            total_bytes,
            source_summary: summarise_sources(items),
            destination: plan.kind.destination().map(str::to_string),
            collisions,
            missing,
            unsupported,
            recoverability: recoverability(&plan.kind, self.mutator.supports_recycle()),
            revalidation: super::identity::preview_revalidation(items),
            network,
            warnings,
            items: items
                .iter()
                .take(PREVIEW_SAMPLE)
                .map(|i| PreviewItem {
                    scan_id: i.scan_id.clone(),
                    node_id: i.node_id,
                    display_path: i.display_path.clone(),
                    destination_path: i.destination_display.clone(),
                    size: i.size,
                    is_directory: i.object_type == ObjectType::Directory,
                    issue: i.issue,
                })
                .collect(),
            scan_ids,
        }
    }

    // ----- execution -------------------------------------------------------

    /// Run a previewed plan. Returns as soon as the batch is registered; the
    /// caller follows it through events or `get`.
    pub fn execute(self: &Arc<Self>, operation_id: &OperationId) -> AppResult<OperationRecord> {
        self.execute_at(operation_id, now_ms())
    }

    /// [`Self::execute`] with the clock supplied rather than read.
    ///
    /// It has to exist alongside [`Self::preview_at`], not instead of it: the
    /// two read the same timestamps ([`PREPARED_TTL_MS`] against
    /// `Prepared::prepared_at`), so a seam on only one of them would have this
    /// method comparing an injected stamp against the wall clock and expiring
    /// every preview a test ever made.
    pub fn execute_at(
        self: &Arc<Self>,
        operation_id: &OperationId,
        now: i64,
    ) -> AppResult<OperationRecord> {
        // Admission, the preview and the session all move under one lock.
        //
        // Counting the running batches, releasing the lock and inserting later
        // is not admission control: two confirmations arriving together both
        // read zero and both start, which is precisely what
        // `MAX_ACTIVE_OPERATIONS` exists to prevent (the collision and
        // revalidation answers stop being well defined once two batches
        // interleave on one filesystem). `ScanManager::register` and
        // `DuplicateManager::start` already reserve their slot this way; this
        // is the same shape.
        //
        // Lock order is sessions -> prepared, and nothing takes them the other
        // way round: `preview` touches `prepared` alone.
        let (prepared, session) = {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            // Every session in the map is running: the worker retires it in
            // the same step that makes the operation read as finished.
            if sessions.len() >= MAX_ACTIVE_OPERATIONS {
                // Returned before the preview is consumed, so a user who
                // confirmed while another batch was running can retry theirs
                // without previewing again.
                return Err(AppError::validation(
                    "OPERATION_ALREADY_RUNNING",
                    "Wait for the running file operation to finish",
                ));
            }

            let prepared = {
                let mut prepared = self.prepared.lock().unwrap_or_else(PoisonError::into_inner);
                // An expired preview reads as one that was never taken, which is
                // the same answer the user already gets after eight newer ones
                // push it off the front.
                expire_prepared(&mut prepared, now);
                let index = prepared
                    .iter()
                    .position(|p| p.operation_id == *operation_id)
                    .ok_or_else(|| {
                        AppError::validation(
                            "OPERATION_NOT_PREVIEWED",
                            "Preview the operation again before running it",
                        )
                    })?;
                prepared.remove(index).ok_or_else(|| {
                    AppError::internal("OPERATION_NOT_PREVIEWED", "The preview disappeared")
                })?
            };

            let session = Arc::new(Session {
                cancel: CancellationToken::new(),
                progress: Mutex::new(OperationProgress {
                    total_items: prepared.items.len() as u64,
                    total_bytes: prepared.preview.total_bytes,
                    ..OperationProgress::default()
                }),
            });
            sessions.insert(prepared.operation_id.clone(), Arc::clone(&session));
            (prepared, session)
        };

        let started_at = now;
        let progress = OperationProgress {
            total_items: prepared.items.len() as u64,
            total_bytes: prepared.preview.total_bytes,
            ..OperationProgress::default()
        };
        let record = CatalogOperation {
            operation_id: prepared.operation_id.clone(),
            kind: prepared.plan.kind.clone(),
            state: OperationState::Running,
            collision_policy: prepared.plan.collision_policy,
            started_at,
            completed_at: None,
            source_summary: prepared.preview.source_summary.clone(),
            destination: prepared.preview.destination.clone(),
            initiated_by: prepared.plan.initiated_by.clone(),
            progress,
            scan_ids: prepared.preview.scan_ids.clone(),
            failure: None,
        };

        // Everything from here on can fail, and the slot above is already
        // reserved. Each failure path releases it: a `Running` session left in
        // the map is never terminal, so it would wedge admission for the rest
        // of the process's life.
        let id = prepared.operation_id.clone();
        let journaled = {
            let mut catalog = self.catalog();
            catalog.insert_operation(&record).and_then(|()| {
                let rows: Vec<CatalogOperationItem> = prepared
                    .items
                    .iter()
                    .map(|i| CatalogOperationItem {
                        item_id: 0,
                        scan_id: i.scan_id.clone(),
                        node_id: i.node_id,
                        source_path: i.display_path.clone(),
                        destination_path: i.destination_display.clone(),
                        size: i.size,
                        outcome: ItemOutcome::Pending,
                        issue: None,
                        os_code: None,
                        message: None,
                        completed_at: None,
                    })
                    .collect();
                catalog.insert_operation_items(&prepared.operation_id, &rows)
            })
        };
        if let Err(err) = journaled {
            self.release_slot(&id);
            return Err(err);
        }

        self.emit(OperationEventKind::State, &record);

        let manager = Arc::clone(self);
        if let Err(err) = std::thread::Builder::new()
            .name(format!("omnispace-operation-{}", id.as_str()))
            .spawn(move || manager.run(prepared, session))
        {
            self.release_slot(&id);
            return Err(
                AppError::internal("OPERATION_THREAD", "Could not start the operation")
                    .with_details(err.to_string()),
            );
        }
        // The `Running` snapshot journaled above, not a re-read: the worker
        // is already running, and a subscriber acting on its terminal event
        // may have deleted the row before a read here would reach it.
        Ok(record)
    }

    /// Give back an admission slot reserved by [`Self::execute`] that never
    /// became a running batch.
    fn release_slot(&self, operation_id: &OperationId) {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(operation_id);
    }

    fn run(self: Arc<Self>, prepared: Prepared, session: Arc<Session>) {
        let operation_id = prepared.operation_id.clone();
        let outcome = self.run_items(&prepared, &session);
        let progress = session.progress();
        let state = match &outcome {
            Ok(()) => progress.terminal_state(session.cancel.is_cancelled()),
            Err(_) => OperationState::Failed,
        };

        let failure = outcome.err();
        let completed_at = now_ms();
        // Only a batch that actually changed something invalidates a scan.
        let touched = if progress.succeeded > 0 {
            touched_roots(&prepared)
        } else {
            Vec::new()
        };
        self.retire(
            &operation_id,
            state,
            &progress,
            completed_at,
            failure.as_ref(),
            &touched,
        );
    }

    /// Publish the terminal row and retire the session as one step, then
    /// announce it. The only place a session leaves the map and the only
    /// place a terminal `operations://state` event is emitted (twin of
    /// `DuplicateManager::retire`).
    ///
    /// Nested sessions -> catalog. `get`/`list`/`delete` take the two guards
    /// one after the other, never nested, so this order cannot deadlock
    /// them. The event is built from the row read back under both guards --
    /// while the session is still in the map `delete` refuses, so the row
    /// cannot vanish -- and emitted only after both guards drop (a
    /// subscriber may call `delete` from inside the sink, which needs the
    /// sessions lock) (issue #85).
    fn retire(
        &self,
        operation_id: &OperationId,
        state: OperationState,
        progress: &OperationProgress,
        completed_at: i64,
        failure: Option<&AppError>,
        touched: &[String],
    ) {
        let retired = {
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            let retired = {
                let catalog = self.catalog();
                let _ = catalog.update_operation_progress(
                    operation_id,
                    state,
                    progress,
                    Some(completed_at),
                    failure,
                );
                if progress.succeeded > 0 {
                    let stale = stale_scan_ids(&catalog, touched);
                    let _ = catalog.mark_scans_stale(&stale, completed_at);
                }
                catalog.get_operation(operation_id).ok().flatten()
            };
            sessions.remove(operation_id);
            retired
        };
        if let Some(record) = retired {
            self.emit(OperationEventKind::State, &record);
        }
    }

    /// The item loop. Returns `Err` only when the *batch* could not run;
    /// per-item problems are results, not errors.
    fn run_items(&self, prepared: &Prepared, session: &Arc<Session>) -> AppResult<()> {
        let mut archive = match &prepared.plan.kind {
            OperationKind::ArchiveZip { destination } => {
                let path = PathBuf::from(destination);
                Some(ArchiveBuilder::create(&path).map_err(|r| {
                    AppError::new(
                        crate::error::ErrorCategory::Operation,
                        "ARCHIVE_CREATE_FAILED",
                        r.message,
                    )
                    .with_path(destination.clone())
                })?)
            }
            _ => None,
        };

        let mut pending: Vec<OperationItemResult> = Vec::with_capacity(JOURNAL_BATCH);
        let mut last_event = Instant::now();
        let mut aborted = None;

        for item in &prepared.items {
            if session.cancel.is_cancelled() {
                break;
            }
            let outcome = self.run_one(&prepared.plan, item, &mut archive, &session.cancel);
            let (result, bytes) = match outcome {
                Ok((destination, bytes)) => (
                    OperationItemResult {
                        scan_id: item.scan_id.clone(),
                        node_id: item.node_id,
                        outcome: ItemOutcome::Succeeded,
                        issue: None,
                        os_code: None,
                        message: None,
                        destination_path: destination,
                        completed_at: now_ms(),
                    },
                    bytes.max(item.size),
                ),
                Err(rejection) => {
                    if rejection.issue == ItemIssue::Cancelled {
                        aborted = Some(());
                    }
                    (
                        OperationItemResult {
                            scan_id: item.scan_id.clone(),
                            node_id: item.node_id,
                            outcome: outcome_for(rejection.issue),
                            issue: Some(rejection.issue),
                            os_code: rejection.os_code,
                            message: Some(rejection.message),
                            destination_path: None,
                            completed_at: now_ms(),
                        },
                        0,
                    )
                }
            };

            {
                let mut progress = session
                    .progress
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                progress.processed_items += 1;
                progress.bytes_done = progress.bytes_done.saturating_add(bytes);
                match result.outcome {
                    ItemOutcome::Succeeded => progress.succeeded += 1,
                    ItemOutcome::Skipped => progress.skipped += 1,
                    ItemOutcome::Failed => progress.failed += 1,
                    ItemOutcome::Pending => {}
                }
            }
            pending.push(result);

            if pending.len() >= JOURNAL_BATCH {
                self.flush(&prepared.operation_id, &mut pending, session);
            }
            if last_event.elapsed().as_millis() >= PROGRESS_INTERVAL_MS {
                last_event = Instant::now();
                if let Ok(record) = self.get(&prepared.operation_id) {
                    self.emit(OperationEventKind::Progress, &record);
                }
            }
            if aborted.is_some() {
                break;
            }
        }

        self.flush(&prepared.operation_id, &mut pending, session);

        // Whatever the loop never reached is cancelled, not silently pending.
        if session.cancel.is_cancelled() || aborted.is_some() {
            let processed = session.progress().processed_items as usize;
            let rest: Vec<OperationItemResult> = prepared.items
                [processed.min(prepared.items.len())..]
                .iter()
                .map(|item| OperationItemResult {
                    scan_id: item.scan_id.clone(),
                    node_id: item.node_id,
                    outcome: ItemOutcome::Skipped,
                    issue: Some(ItemIssue::Cancelled),
                    os_code: None,
                    message: Some("Cancelled before this item was reached".into()),
                    destination_path: None,
                    completed_at: now_ms(),
                })
                .collect();
            if !rest.is_empty() {
                let mut catalog = self.catalog();
                let _ = catalog.complete_operation_items(&prepared.operation_id, &rest);
            }
        }

        match archive {
            Some(builder) if session.cancel.is_cancelled() => builder.abandon(),
            Some(builder) => builder.finish().map_err(|r| {
                AppError::new(
                    crate::error::ErrorCategory::Operation,
                    "ARCHIVE_FINISH_FAILED",
                    r.message,
                )
            })?,
            None => {}
        }
        Ok(())
    }

    /// One item: revalidate, look again, resolve the destination, mutate.
    /// Returns the destination it actually wrote and the bytes it moved.
    fn run_one(
        &self,
        plan: &OperationPlan,
        item: &ResolvedItem,
        archive: &mut Option<ArchiveBuilder>,
        cancel: &CancellationToken,
    ) -> Result<(Option<String>, u64), Rejection> {
        if let Some(issue) = item.issue {
            // Preview already found a reason; do not discover it twice.
            if issue != ItemIssue::Collision || plan.collision_policy == CollisionPolicy::Skip {
                return Err(Rejection {
                    issue,
                    os_code: None,
                    message: preview_issue_message(issue),
                });
            }
        }

        // The check that matters: the object as it is now, not as it was.
        let facts = validate::revalidate(item)?;

        match &plan.kind {
            OperationKind::ArchiveZip { .. } => {
                let builder = archive.as_mut().ok_or_else(|| Rejection {
                    issue: ItemIssue::FailedIo,
                    os_code: None,
                    message: "The archive was not created".into(),
                })?;
                validate::still_matches(&item.source, &facts)?;
                let bytes = builder.add(item, cancel)?;
                Ok((None, bytes))
            }
            OperationKind::Recycle => {
                validate::still_matches(&item.source, &facts)?;
                self.mutator.recycle(&item.source)?;
                Ok((None, item.size))
            }
            OperationKind::PermanentDelete => {
                validate::still_matches(&item.source, &facts)?;
                self.mutator.delete(&item.source, cancel)?;
                Ok((None, item.size))
            }
            OperationKind::Rename { .. } => {
                let destination = item.destination.clone().ok_or_else(missing_destination)?;
                // Last look at the source before anything destructive: an
                // Overwrite removes the existing destination, and nothing
                // may be removed on behalf of a source that has already
                // changed (issue #92). No re-check after the removal -- a
                // rejection there would leave the destination gone with
                // nothing written.
                validate::still_matches(&item.source, &facts)?;
                let destination = self.resolve_collision(&destination, plan.collision_policy)?;
                self.mutator.rename(&item.source, &destination)?;
                Ok((Some(display_of(&destination)), item.size))
            }
            OperationKind::Copy { .. } => {
                let destination = item.destination.clone().ok_or_else(missing_destination)?;
                // See the comment on the Rename arm above (issue #92).
                validate::still_matches(&item.source, &facts)?;
                let destination = self.resolve_collision(&destination, plan.collision_policy)?;
                let bytes = self.mutator.copy(&item.source, &destination, cancel)?;
                Ok((Some(display_of(&destination)), bytes))
            }
            OperationKind::Move { .. } | OperationKind::Quarantine { .. } => {
                let destination = item.destination.clone().ok_or_else(missing_destination)?;
                // See the comment on the Rename arm above (issue #92).
                validate::still_matches(&item.source, &facts)?;
                let destination = self.resolve_collision(&destination, plan.collision_policy)?;
                let bytes = self.mutator.move_to(&item.source, &destination, cancel)?;
                Ok((Some(display_of(&destination)), bytes))
            }
        }
    }

    /// Collisions are re-checked here, not trusted from the preview: the
    /// destination can fill up between the two.
    fn resolve_collision(
        &self,
        destination: &Path,
        policy: CollisionPolicy,
    ) -> Result<PathBuf, Rejection> {
        if !destination.exists() {
            return Ok(destination.to_path_buf());
        }
        match policy {
            CollisionPolicy::Skip => Err(Rejection {
                issue: ItemIssue::Collision,
                os_code: None,
                message: "Something with that name is already there".into(),
            }),
            CollisionPolicy::KeepBoth => Ok(fsops::unique_destination(destination)),
            CollisionPolicy::Overwrite => {
                self.mutator.remove_for_overwrite(destination)?;
                Ok(destination.to_path_buf())
            }
        }
    }

    fn flush(
        &self,
        operation_id: &OperationId,
        pending: &mut Vec<OperationItemResult>,
        session: &Arc<Session>,
    ) {
        if pending.is_empty() {
            return;
        }
        let progress = session.progress();
        let mut catalog = self.catalog();
        let _ = catalog.complete_operation_items(operation_id, pending);
        let _ = catalog.update_operation_progress(
            operation_id,
            OperationState::Running,
            &progress,
            None,
            None,
        );
        pending.clear();
    }

    // ----- reads -----------------------------------------------------------

    /// Journal row with live counters overlaid while the batch is running.
    pub fn get(&self, operation_id: &OperationId) -> AppResult<OperationRecord> {
        let mut record = self.catalog().get_operation(operation_id)?.ok_or_else(|| {
            AppError::validation("OPERATION_NOT_FOUND", "No such operation")
                .with_details(operation_id.to_string())
        })?;
        if let Some(session) = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(operation_id)
        {
            // Hide the whole terminal triple, not just the state: `retire`
            // writes the terminal row and removes the session under one
            // sessions guard now, so this window is no longer reachable from
            // `run` (issue #85). The overlay stays anyway -- session
            // membership IS the running state, and a stale read of `record`
            // taken before the lock above must still be corrected.
            record.progress = session.progress();
            record.state = OperationState::Running;
            record.completed_at = None;
            record.failure = None;
        }
        Ok(record)
    }

    pub fn list(&self, limit: u32) -> AppResult<Vec<OperationRecord>> {
        let mut rows = self.catalog().list_operations(limit.clamp(1, 500))?;
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        for row in &mut rows {
            if let Some(session) = sessions.get(&row.operation_id) {
                row.progress = session.progress();
                row.state = OperationState::Running;
                row.completed_at = None;
                row.failure = None;
            }
        }
        Ok(rows)
    }

    pub fn items(
        &self,
        operation_id: &OperationId,
        page: PageRequest,
    ) -> AppResult<Page<CatalogOperationItem>> {
        let page = page.clamped();
        let catalog = self.catalog();
        let total = catalog.count_operation_items(operation_id)?;
        let items = catalog.list_operation_items(
            operation_id,
            i64::try_from(page.offset).unwrap_or(i64::MAX),
            page.limit,
        )?;
        Ok(Page {
            items,
            offset: page.offset,
            total: Some(total),
            partial: false,
        })
    }

    pub fn cancel(&self, operation_id: &OperationId) -> AppResult<()> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        match sessions.get(operation_id) {
            Some(session) => {
                session.cancel.cancel();
                Ok(())
            }
            None => Err(AppError::validation(
                "OPERATION_NOT_RUNNING",
                "That operation is not running",
            )),
        }
    }

    /// Remove a finished operation from the journal. Refuses while it runs.
    pub fn delete(&self, operation_id: &OperationId) -> AppResult<()> {
        if self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(operation_id)
        {
            return Err(AppError::validation(
                "OPERATION_RUNNING",
                "Cancel the operation before removing its journal entry",
            ));
        }
        if !self.catalog().remove_operation(operation_id)? {
            return Err(AppError::validation(
                "OPERATION_NOT_FOUND",
                "No such operation",
            ));
        }
        Ok(())
    }

    fn emit(&self, kind: OperationEventKind, record: &OperationRecord) {
        self.events.emit(OperationEvent {
            kind,
            operation: record.clone(),
        });
    }
}

fn outcome_for(issue: ItemIssue) -> ItemOutcome {
    match issue {
        // Deliberately not touched: the object moved, the name was taken, or
        // the user cancelled. None of these is a failure of the operation.
        ItemIssue::Missing
        | ItemIssue::Changed
        | ItemIssue::Replaced
        | ItemIssue::Collision
        | ItemIssue::Cancelled => ItemOutcome::Skipped,
        ItemIssue::Inaccessible
        | ItemIssue::Unsupported
        | ItemIssue::FailedIo
        | ItemIssue::CopiedNotRemoved => ItemOutcome::Failed,
    }
}

fn preview_issue_message(issue: ItemIssue) -> String {
    match issue {
        ItemIssue::Missing => "The item was already gone when the operation was previewed".into(),
        ItemIssue::Collision => "Something with that name is already there".into(),
        ItemIssue::Unsupported => "This item cannot take part in this operation".into(),
        other => format!("{other:?}"),
    }
}

/// Spec §4 "all-copies warning": the selection covers every member of `groups`
/// duplicate groups. A warning, never a refusal — deleting every copy is a
/// legitimate choice, it just deserves to be said out loud (FR-903). TS twin:
/// `everyCopySelectedWarning` in `src/lib/tauri/dto/operations.ts`.
fn every_copy_selected_warning(groups: u64) -> String {
    let noun = if groups == 1 {
        "duplicate group"
    } else {
        "duplicate groups"
    };
    format!(
        "Every copy in {groups} {noun} is selected. Nothing of those files would stay where it is."
    )
}

fn missing_destination() -> Rejection {
    Rejection {
        issue: ItemIssue::Unsupported,
        os_code: None,
        message: "No destination was computed for this item".into(),
    }
}

fn display_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn recoverability(kind: &OperationKind, recycle_supported: bool) -> Recoverability {
    match kind {
        OperationKind::Copy { .. } | OperationKind::ArchiveZip { .. } => {
            Recoverability::NothingRemoved
        }
        OperationKind::Move { .. }
        | OperationKind::Rename { .. }
        | OperationKind::Quarantine { .. } => Recoverability::MovedElsewhere,
        OperationKind::Recycle if recycle_supported => Recoverability::OsRecycleBin,
        OperationKind::Recycle | OperationKind::PermanentDelete => Recoverability::NotRecoverable,
    }
}

fn summarise_sources(items: &[ResolvedItem]) -> String {
    match items.split_first() {
        None => String::new(),
        Some((first, [])) => first.display_path.clone(),
        Some((first, rest)) => {
            let parent = first
                .display_path
                .rsplit_once(['\\', '/'])
                .map(|(head, _)| head.to_string())
                .unwrap_or_else(|| first.display_path.clone());
            format!("{} item(s) under {parent}", rest.len() + 1)
        }
    }
}

/// Directories whose contents this operation changed: the sources it removed
/// or renamed, and the destinations it wrote into.
fn touched_roots(prepared: &Prepared) -> Vec<String> {
    let mut roots: Vec<String> = Vec::new();
    let mut push = |path: String| {
        if !path.is_empty() && !roots.contains(&path) {
            roots.push(path);
        }
    };
    if prepared.plan.kind.removes_originals()
        || matches!(prepared.plan.kind, OperationKind::Rename { .. })
    {
        for item in &prepared.items {
            push(item.display_path.clone());
        }
    }
    if let Some(destination) = prepared.plan.kind.destination() {
        push(destination.to_string());
    }
    roots
}

/// Scans whose root contains any touched path. Prefix matching is enough: a
/// scan root is a directory and every path inside it starts with it.
fn stale_scan_ids(catalog: &CatalogDb, touched: &[String]) -> Vec<ScanId> {
    let Ok(scans) = catalog.list_scans() else {
        return Vec::new();
    };
    scans
        .into_iter()
        .filter(|scan| {
            touched.iter().any(|path| {
                fsops::is_same_or_inside(Path::new(&scan.display_path), Path::new(path))
            })
        })
        .map(|scan| scan.scan_id)
        .collect()
}

/// Work out where every item goes, and notice up front what cannot work.
/// Drop previews older than [`PREPARED_TTL_MS`].
///
/// The queue is in insertion order and `preview` stamps monotonically, so the
/// expired entries are always a prefix: this stops at the first live one rather
/// than walking the whole queue.
fn expire_prepared(prepared: &mut VecDeque<Prepared>, now: i64) {
    while prepared
        .front()
        .is_some_and(|p| now.saturating_sub(p.prepared_at) > PREPARED_TTL_MS)
    {
        prepared.pop_front();
    }
}

fn assign_destinations(
    plan: &OperationPlan,
    items: &mut [ResolvedItem],
    now: i64,
    drive_kind: &dyn Fn(char) -> VolumeKind,
) -> AppResult<()> {
    if let Some(destination) = plan.kind.destination() {
        let destination = Path::new(destination);
        for item in items.iter() {
            if item.object_type == ObjectType::Directory
                && fsops::is_same_or_inside(&item.source, destination)
            {
                return Err(AppError::validation(
                    "DESTINATION_INSIDE_SOURCE",
                    "The destination is inside one of the selected folders",
                )
                .with_path(display_of(destination)));
            }
        }
    }

    for item in items.iter_mut() {
        let destination = match &plan.kind {
            OperationKind::Copy { destination } | OperationKind::Move { destination } => {
                Some(Path::new(destination).join(&item.name))
            }
            OperationKind::Rename { new_name } => item
                .source
                .parent()
                .map(|parent| parent.join(new_name.trim())),
            OperationKind::Quarantine { quarantine_root } => Some(quarantine::destination_for(
                quarantine_root,
                &item.relative,
                &item.name,
                now,
            )),
            OperationKind::ArchiveZip { .. }
            | OperationKind::Recycle
            | OperationKind::PermanentDelete => None,
        };

        if let Some(destination) = destination {
            // Both sides must be display-form: `item.source` is the
            // long-path/verbatim form the scan recorded for IO, which never
            // matches `quarantine_root`'s display form on Windows shares or
            // drives, so the comparison lives on `item.display_path`
            // instead (issue #96; Windows validation required).
            let already_quarantined = match &plan.kind {
                OperationKind::Quarantine { quarantine_root } => {
                    quarantine::is_inside(quarantine_root, Path::new(&item.display_path))
                }
                _ => false,
            };
            if destination == item.source || already_quarantined {
                // Quarantining something already in quarantine would nest it
                // one level deeper and detach the journaled relative path
                // from where the item originally lived; refuse rather than
                // nest (issue #96).
                item.issue = Some(ItemIssue::Unsupported);
            } else if destination.exists() {
                item.issue = Some(ItemIssue::Collision);
            }
            item.destination_display = Some(display_of(&destination));
            item.destination = Some(destination);
        }

        // No Recycle Bin on a share, a mapped drive or a device path
        // (windows.rs refuses these at run time through the same predicate);
        // say so at preview so the confirmation counts them out (issues #77,
        // #86).
        if item.issue.is_none()
            && matches!(plan.kind, OperationKind::Recycle)
            && recycle::recycle_bin_for(&item.display_path, drive_kind) == RecycleBin::Absent
        {
            item.issue = Some(ItemIssue::Unsupported);
        }

        // Noticed at preview time so the confirmation can say so; still
        // re-checked before the mutation.
        if item.issue.is_none() && !item.source.exists() {
            item.issue = Some(ItemIssue::Missing);
        }
        if matches!(
            item.object_type,
            ObjectType::ReparsePoint | ObjectType::Other
        ) && !plan.kind.removes_originals()
        {
            // Copying or archiving a link would either duplicate a link or
            // silently follow it; neither is what the user selected.
            item.issue = Some(ItemIssue::Unsupported);
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::domain::NodeId;
    use crate::operations::api::{
        CollectingOperationEvents, NoopOperationEvents, OperationEvent, OperationEventSink,
    };
    use crate::operations::tests_support::sample_record;

    /// The literal is also asserted by `operations-groups.test.ts` ("words the
    /// warning like the Rust service"); the two tests are what keep the mock
    /// and the backend byte-identical (issue #72).
    #[test]
    fn every_copy_warning_matches_the_mock_word_for_word() {
        assert_eq!(
            every_copy_selected_warning(1),
            "Every copy in 1 duplicate group is selected. Nothing of those files would stay where it is."
        );
        assert_eq!(
            every_copy_selected_warning(2),
            "Every copy in 2 duplicate groups is selected. Nothing of those files would stay where it is."
        );
    }

    /// A manager over an empty temporary app directory.
    fn manager() -> (tempfile::TempDir, Arc<OperationManager>) {
        manager_with(Arc::new(NoopOperationEvents))
    }

    /// [`manager`] with the event sink supplied, so a test can observe or
    /// react to what `retire` emits.
    fn manager_with(
        events: Arc<dyn OperationEventSink>,
    ) -> (tempfile::TempDir, Arc<OperationManager>) {
        let tmp = tempfile::tempdir().expect("tempdir");
        let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
        dirs.ensure().expect("app dirs");
        let catalog = Arc::new(Mutex::new(
            CatalogDb::open(dirs.catalog_db()).expect("catalog"),
        ));
        let duplicates = Arc::new(crate::duplicates::DuplicateManager::new(
            crate::duplicates::DuplicateResourceConfig::default(),
            dirs.clone(),
            Arc::clone(&catalog),
            Arc::new(crate::duplicates::NoopDuplicateEvents),
        ));
        (
            tmp,
            Arc::new(OperationManager::new(dirs, catalog, duplicates, events)),
        )
    }

    /// Issue #80: `get`/`list` overlay Running while a session exists, but
    /// only touched `state` and `progress`, leaving `completed_at` and
    /// `failure` from a terminal row visible on a record the caller is told
    /// is still running. This test drives that overlay directly by planting
    /// a session next to a terminal row rather than by racing `retire`
    /// (issue #85 closed the only window `run` used to leave open).
    #[test]
    fn a_live_session_hides_the_terminal_row_entirely() {
        let (_tmp, manager) = manager();
        let mut record = sample_record();
        record.state = OperationState::Failed;
        record.completed_at = Some(2);
        record.failure = Some(AppError::internal("OPERATION_IO", "boom"));
        let id = record.operation_id.clone();
        manager.catalog().insert_operation(&record).expect("row");
        manager.sessions.lock().unwrap().insert(
            id.clone(),
            Arc::new(Session {
                cancel: CancellationToken::new(),
                progress: Mutex::new(OperationProgress {
                    processed_items: 3,
                    ..OperationProgress::default()
                }),
            }),
        );

        let got = manager.get(&id).expect("get");
        assert_eq!(got.state, OperationState::Running);
        assert!(got.completed_at.is_none());
        assert!(got.failure.is_none());
        assert_eq!(got.progress.processed_items, 3);

        let listed = manager.list(10).expect("list");
        assert_eq!(listed[0].state, OperationState::Running);
        assert!(listed[0].completed_at.is_none());
        assert!(listed[0].failure.is_none());

        let err = manager
            .delete(&id)
            .expect_err("delete must refuse while the session exists");
        assert_eq!(err.code, "OPERATION_RUNNING");

        manager.sessions.lock().unwrap().remove(&id);
        let got = manager.get(&id).expect("get");
        assert_eq!(got.state, OperationState::Failed);
        assert_eq!(got.completed_at, Some(2));
        assert!(got.failure.is_some());
        manager
            .delete(&id)
            .expect("a run seen as terminal must be deletable");
    }

    fn resolved_item(node: i64, path: &str) -> ResolvedItem {
        ResolvedItem {
            scan_id: ScanId::new("scan-a"),
            node_id: NodeId(node),
            name: path.rsplit('\\').next().unwrap_or(path).to_string(),
            display_path: path.to_string(),
            source: PathBuf::from(path),
            object_type: ObjectType::File,
            size: 1,
            modified_at: None,
            identity: None,
            destination: None,
            destination_display: None,
            relative: path.to_string(),
            issue: None,
        }
    }

    fn recycle_plan() -> OperationPlan {
        OperationPlan {
            kind: OperationKind::Recycle,
            items: Vec::new(),
            collision_policy: CollisionPolicy::Skip,
            initiated_by: "test".into(),
            groups: Vec::new(),
        }
    }

    fn permanent_delete_plan() -> OperationPlan {
        OperationPlan {
            kind: OperationKind::PermanentDelete,
            items: Vec::new(),
            collision_policy: CollisionPolicy::Skip,
            initiated_by: "test".into(),
            groups: Vec::new(),
        }
    }

    #[test]
    fn recycle_marks_network_items_unsupported_at_preview() {
        let tmp = tempfile::tempdir().unwrap();
        let local = tmp.path().join("a.txt");
        std::fs::write(&local, b"x").unwrap();

        let mut items = vec![
            resolved_item(1, "\\\\fs01\\eng\\a.txt"),
            resolved_item(2, local.to_str().unwrap()),
        ];

        assign_destinations(&recycle_plan(), &mut items, now_ms(), &|_| {
            VolumeKind::Fixed
        })
        .unwrap();

        assert_eq!(items[0].issue, Some(ItemIssue::Unsupported));
        assert_eq!(items[1].issue, None);
    }

    #[test]
    fn permanent_delete_does_not_mark_network_items_unsupported() {
        let mut items = vec![resolved_item(1, "\\\\fs01\\eng\\a.txt")];

        assign_destinations(&permanent_delete_plan(), &mut items, now_ms(), &|_| {
            VolumeKind::Fixed
        })
        .unwrap();

        assert_ne!(items[0].issue, Some(ItemIssue::Unsupported));
    }

    /// Issue #86: preview used to notice only UNC shares. `windows.rs`
    /// additionally refuses `\\.\`/`\\?\` non-drive paths and any drive
    /// letter that is not fixed or removable (mapped, optical, unknown),
    /// so those used to pass preview and only fail at execution.
    #[test]
    fn recycle_refuses_mapped_drives_and_device_paths_at_preview() {
        let kind = |letter: char| match letter.to_ascii_uppercase() {
            'C' | 'E' => VolumeKind::Fixed,
            'Z' => VolumeKind::Mapped,
            'F' => VolumeKind::Optical,
            _ => VolumeKind::Unknown,
        };
        let mut items = vec![
            resolved_item(1, "Z:\\archive\\a.txt"),
            resolved_item(2, "\\\\.\\PhysicalDrive0"),
            resolved_item(3, "\\\\?\\Volume{0000}\\a.txt"),
            resolved_item(4, "F:\\iso\\a.txt"),
            resolved_item(5, "\\\\?\\C:\\data\\a.txt"),
            resolved_item(6, "E:\\a.txt"),
        ];

        assign_destinations(&recycle_plan(), &mut items, now_ms(), &kind).unwrap();

        for item in &items[..4] {
            assert_eq!(
                item.issue,
                Some(ItemIssue::Unsupported),
                "{:?}",
                item.display_path
            );
        }
        // These would-be-Present items land on a drive that does not exist on
        // this test machine, so preview instead notices `Missing` -- the
        // point here is only that neither is `Unsupported`.
        for item in &items[4..] {
            assert_ne!(
                item.issue,
                Some(ItemIssue::Unsupported),
                "{:?}",
                item.display_path
            );
        }
    }

    /// A sink that, on seeing a terminal `operations://state` event, calls
    /// back into the manager's `delete` from inside `emit` -- exactly what a
    /// subscriber reacting to "this operation just finished" would do. If
    /// `retire` emitted while still holding the sessions lock, this deadlocks
    /// the worker thread; the std `Mutex` here is not reentrant.
    #[derive(Default)]
    struct DeleteOnTerminal {
        manager: std::sync::OnceLock<std::sync::Weak<OperationManager>>,
        seen: Mutex<Vec<(OperationEvent, Result<(), String>)>>,
    }

    impl OperationEventSink for DeleteOnTerminal {
        fn emit(&self, event: OperationEvent) {
            if event.kind != OperationEventKind::State || !event.operation.state.is_terminal() {
                return;
            }
            let Some(manager) = self.manager.get().and_then(std::sync::Weak::upgrade) else {
                return;
            };
            let result = manager
                .delete(&event.operation.operation_id)
                .map_err(|e| e.code);
            self.seen.lock().unwrap().push((event, result));
        }
    }

    /// Issue #85: `run` used to write the terminal row, drop the catalog
    /// guard, remove the session, and only then re-read the row through
    /// `get`. A `delete` landing in the gap between the session leaving the
    /// map and that re-read made `get` fail with `OPERATION_NOT_FOUND`, so
    /// the run's only terminal event was silently dropped. `retire` reads
    /// the row back under the same guards it writes and removes the session
    /// under, so a delete issued from inside the sink -- the earliest any
    /// observer can act on the event -- still sees the row.
    #[test]
    fn the_terminal_event_survives_a_delete_issued_from_inside_the_sink() {
        let sink = Arc::new(DeleteOnTerminal::default());
        let (_tmp, manager) = manager_with(Arc::clone(&sink) as Arc<dyn OperationEventSink>);
        sink.manager.set(Arc::downgrade(&manager)).unwrap();

        let mut record = sample_record();
        record.state = OperationState::Running;
        let id = record.operation_id.clone();
        manager.catalog().insert_operation(&record).expect("row");
        manager.sessions.lock().unwrap().insert(
            id.clone(),
            Arc::new(Session {
                cancel: CancellationToken::new(),
                progress: Mutex::new(OperationProgress::default()),
            }),
        );

        manager.retire(
            &id,
            OperationState::Completed,
            &OperationProgress::default(),
            2,
            None,
            &[],
        );

        let seen = sink.seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].0.kind, OperationEventKind::State);
        assert_eq!(seen[0].0.operation.state, OperationState::Completed);
        assert_eq!(seen[0].0.operation.completed_at, Some(2));
        assert_eq!(seen[0].1, Ok(()));
        drop(seen);

        let err = manager.get(&id).expect_err("row was deleted from the sink");
        assert_eq!(err.code, "OPERATION_NOT_FOUND");
        assert!(!manager.sessions.lock().unwrap().contains_key(&id));
    }

    /// Mirrors the duplicates read-modify-write guard: `retire` must never
    /// resurrect a row that was deleted while the operation was still
    /// nominally running (e.g. by an admin journal-clear racing the finish).
    #[test]
    fn a_retired_row_that_was_already_deleted_emits_nothing() {
        let sink = Arc::new(CollectingOperationEvents::default());
        let (_tmp, manager) = manager_with(Arc::clone(&sink) as Arc<dyn OperationEventSink>);

        let id = sample_record().operation_id;
        manager.sessions.lock().unwrap().insert(
            id.clone(),
            Arc::new(Session {
                cancel: CancellationToken::new(),
                progress: Mutex::new(OperationProgress::default()),
            }),
        );

        manager.retire(
            &id,
            OperationState::Completed,
            &OperationProgress::default(),
            2,
            None,
            &[],
        );

        assert!(sink.events().is_empty());
        assert!(!manager.sessions.lock().unwrap().contains_key(&id));
    }
}
