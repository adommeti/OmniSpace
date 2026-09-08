//! Import/export job orchestration: `.omniscan` package export/import and
//! CSV/XLSX report exports, run on a dedicated named thread with throttled
//! progress events and a cancellation token per job. Mirrors
//! `operations::service`'s session shape (ARCHITECTURE.md, ADR-012).
//!
//! Every job runs to completion before the public method returns -- the
//! Tauri commands hand back the finished `ExportOutcome`/`ImportOutcome`
//! directly, not a job id to poll. The dedicated thread plus the sessions map
//! exist so a *different*, concurrent `cancel_import_export` call can reach
//! a job while its owning command is still blocked waiting on it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::db::{AppDirs, CatalogDb};
use crate::domain::CancellationToken;
use crate::error::{AppError, AppResult};
use crate::query::QueryService;
use crate::scan::time::now_ms;

use super::api::{
    ExportOutcome, ExportReportRequest, ExportScanRequest, ImportExportEvent,
    ImportExportEventSink, ImportExportProgress, ImportOutcome, JobKind, JobPhase,
};

/// Import/export jobs are serialised, same reasoning as
/// `operations::MAX_ACTIVE_OPERATIONS`: a report export pages the same query
/// service a concurrent package export/import would also be driving, and
/// there is no product need yet for the two to interleave.
pub const MAX_ACTIVE_IMPORT_EXPORT_JOBS: usize = 1;
/// Minimum spacing between two progress events for one job.
const PROGRESS_INTERVAL_MS: u128 = 250;

/// A running job.
struct Session {
    cancel: CancellationToken,
    progress: Mutex<ImportExportProgress>,
}

impl Session {
    fn progress(&self) -> ImportExportProgress {
        self.progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Emits at most once per [`PROGRESS_INTERVAL_MS`]; the first call always
/// emits so a fast job still gets one progress tick.
struct ProgressThrottle {
    last: Instant,
}

impl ProgressThrottle {
    fn new() -> Self {
        let last = Instant::now()
            .checked_sub(Duration::from_millis(PROGRESS_INTERVAL_MS as u64 + 1))
            .unwrap_or_else(Instant::now);
        Self { last }
    }

    fn should_emit(&mut self) -> bool {
        if self.last.elapsed().as_millis() >= PROGRESS_INTERVAL_MS {
            self.last = Instant::now();
            true
        } else {
            false
        }
    }
}

pub struct ImportExportManager {
    dirs: AppDirs,
    catalog: Arc<Mutex<CatalogDb>>,
    query: Arc<dyn QueryService>,
    events: Arc<dyn ImportExportEventSink>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    counter: AtomicU64,
}

impl std::fmt::Debug for ImportExportManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImportExportManager").finish()
    }
}

impl ImportExportManager {
    pub fn new(
        dirs: AppDirs,
        catalog: Arc<Mutex<CatalogDb>>,
        query: Arc<dyn QueryService>,
        events: Arc<dyn ImportExportEventSink>,
    ) -> Self {
        Self {
            dirs,
            catalog,
            query,
            events,
            sessions: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
        }
    }

    fn mint_job_id(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::SeqCst);
        format!("ie-{:x}-{:03x}", now_ms(), n & 0xfff)
    }

    fn emit(&self, event: ImportExportEvent) {
        self.events.emit(event);
    }

    /// Register a session, run `work` on a dedicated named thread, wait for
    /// it, then remove the session and emit the terminal state -- whatever
    /// `work` returns.
    fn run_job<T, F>(self: &Arc<Self>, kind: JobKind, work: F) -> AppResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&Arc<Self>, &str, &Arc<Session>) -> AppResult<T> + Send + 'static,
    {
        {
            let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            if sessions.len() >= MAX_ACTIVE_IMPORT_EXPORT_JOBS {
                return Err(AppError::validation(
                    "IMPORT_EXPORT_BUSY",
                    "Another import/export job is already running",
                ));
            }
        }

        let job_id = self.mint_job_id();
        let initial = ImportExportProgress {
            job_id: job_id.clone(),
            kind,
            phase: JobPhase::Preparing,
            processed: 0,
            total: None,
            bytes: 0,
        };
        let session = Arc::new(Session {
            cancel: CancellationToken::new(),
            progress: Mutex::new(initial.clone()),
        });
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(job_id.clone(), Arc::clone(&session));
        self.emit(ImportExportEvent::State(initial));

        let manager = Arc::clone(self);
        let thread_job_id = job_id.clone();
        let thread_session = Arc::clone(&session);
        let spawned = std::thread::Builder::new()
            .name(format!("omnispace-import-export-{job_id}"))
            .spawn(move || work(&manager, &thread_job_id, &thread_session));

        let handle = match spawned {
            Ok(handle) => handle,
            Err(e) => {
                self.sessions
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(&job_id);
                return Err(
                    AppError::internal("IMPORT_EXPORT_THREAD", "Could not start the job")
                        .with_details(e.to_string()),
                );
            }
        };

        let result = handle.join().unwrap_or_else(|_| {
            Err(AppError::internal(
                "IMPORT_EXPORT_TASK_PANICKED",
                "The job stopped unexpectedly",
            ))
        });

        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&job_id);

        let mut final_progress = session.progress();
        final_progress.phase = match &result {
            Ok(_) => JobPhase::Done,
            Err(_) if session.cancel.is_cancelled() => JobPhase::Cancelled,
            Err(_) => JobPhase::Failed,
        };
        self.emit(ImportExportEvent::State(final_progress));

        result
    }

    /// Full `.omniscan` snapshot of one scan.
    pub fn export_package(
        self: &Arc<Self>,
        request: ExportScanRequest,
        destination: PathBuf,
    ) -> AppResult<ExportOutcome> {
        let dest_display = destination.to_string_lossy().into_owned();
        self.run_job(JobKind::ExportPackage, move |manager, job_id, session| {
            let mut on_progress = byte_progress_fn(
                manager,
                job_id,
                JobKind::ExportPackage,
                JobPhase::Writing,
                session,
            );
            let bytes = super::export_scan(
                &manager.dirs,
                &manager.catalog,
                &request.scan_id,
                request.include_summary,
                &destination,
                &session.cancel,
                &mut on_progress,
            )?;
            Ok(ExportOutcome {
                path: dest_display,
                bytes,
            })
        })
    }

    /// Validate, stage, verify and install a `.omniscan` package under a
    /// freshly minted local scan id.
    pub fn import_package(self: &Arc<Self>, source: PathBuf) -> AppResult<ImportOutcome> {
        self.run_job(JobKind::ImportPackage, move |manager, job_id, session| {
            let mut on_progress = byte_progress_fn(
                manager,
                job_id,
                JobKind::ImportPackage,
                JobPhase::Validating,
                session,
            );
            let imported = super::import_package(
                &manager.dirs,
                &manager.catalog,
                &source,
                &session.cancel,
                &mut on_progress,
            )?;
            Ok(ImportOutcome {
                scan_id: imported.scan_id,
                display_name: imported.display_name,
                source_package: imported.source_package,
                original_scan_id: imported.original_scan_id,
                exported_at: imported.exported_at,
                root_display_path: imported.root_display_path,
                file_count: imported.file_count,
                logical_bytes: imported.logical_bytes,
                partial: imported.partial,
            })
        })
    }

    /// Current view as CSV.
    pub fn export_report_csv(
        self: &Arc<Self>,
        request: ExportReportRequest,
        destination: PathBuf,
    ) -> AppResult<ExportOutcome> {
        let dest_display = destination.to_string_lossy().into_owned();
        self.run_job(JobKind::ExportReport, move |manager, job_id, session| {
            let mut on_progress = row_progress_fn(
                manager,
                job_id,
                JobKind::ExportReport,
                JobPhase::Writing,
                session,
            );
            let bytes = super::report::export_csv(
                manager.query.as_ref(),
                &request.scope,
                &destination,
                &session.cancel,
                &mut on_progress,
            )?;
            Ok(ExportOutcome {
                path: dest_display,
                bytes,
            })
        })
    }

    /// Current view as an XLSX analysis workbook.
    pub fn export_report_xlsx(
        self: &Arc<Self>,
        request: ExportReportRequest,
        destination: PathBuf,
    ) -> AppResult<ExportOutcome> {
        let dest_display = destination.to_string_lossy().into_owned();
        self.run_job(JobKind::ExportReport, move |manager, job_id, session| {
            let mut on_progress = row_progress_fn(
                manager,
                job_id,
                JobKind::ExportReport,
                JobPhase::Writing,
                session,
            );
            let bytes = super::report::export_xlsx(
                manager.query.as_ref(),
                &request.scope,
                &destination,
                &session.cancel,
                &mut on_progress,
            )?;
            Ok(ExportOutcome {
                path: dest_display,
                bytes,
            })
        })
    }

    pub fn cancel(&self, job_id: &str) -> AppResult<()> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        match sessions.get(job_id) {
            Some(session) => {
                session.cancel.cancel();
                Ok(())
            }
            None => Err(AppError::validation(
                "IMPORT_EXPORT_JOB_NOT_RUNNING",
                "That import/export job is not running",
            )),
        }
    }
}

/// Adapts a byte-oriented `FnMut(u64, u64)` callback (package export/import)
/// into throttled progress events plus an unconditional session update.
fn byte_progress_fn<'a>(
    manager: &'a ImportExportManager,
    job_id: &'a str,
    kind: JobKind,
    phase: JobPhase,
    session: &'a Session,
) -> impl FnMut(u64, u64) + 'a {
    let mut throttle = ProgressThrottle::new();
    move |processed: u64, total: u64| {
        let progress = ImportExportProgress {
            job_id: job_id.to_string(),
            kind,
            phase,
            processed,
            total: Some(total),
            bytes: processed,
        };
        *session
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = progress.clone();
        if throttle.should_emit() {
            manager.emit(ImportExportEvent::Progress(progress));
        }
    }
}

/// Adapts a row-oriented `FnMut(u64, Option<u64>)` callback (report export)
/// into throttled progress events plus an unconditional session update. Row
/// counts have no byte figure to report, so `bytes` stays `0` until the
/// final `ExportOutcome`.
fn row_progress_fn<'a>(
    manager: &'a ImportExportManager,
    job_id: &'a str,
    kind: JobKind,
    phase: JobPhase,
    session: &'a Session,
) -> impl FnMut(u64, Option<u64>) + 'a {
    let mut throttle = ProgressThrottle::new();
    move |processed: u64, total: Option<u64>| {
        let progress = ImportExportProgress {
            job_id: job_id.to_string(),
            kind,
            phase,
            processed,
            total,
            bytes: 0,
        };
        *session
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = progress.clone();
        if throttle.should_emit() {
            manager.emit(ImportExportEvent::Progress(progress));
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::db::{CatalogScan, NewScan, ScanDb, ScanWriter};
    use crate::domain::{
        FileRecord, NodeId, ObjectType, ScanId, ScanProfile, ScanSource, ScanState, TargetKind,
    };
    use crate::error::ErrorCategory;
    use crate::import_export::api::CollectingImportExportEvents;
    use crate::query::SqliteQueryService;

    fn manager(
        root: &std::path::Path,
    ) -> (Arc<ImportExportManager>, Arc<CollectingImportExportEvents>) {
        let dirs = AppDirs::new(root);
        dirs.ensure().unwrap();
        let catalog = CatalogDb::open(dirs.catalog_db()).unwrap();
        let catalog = Arc::new(Mutex::new(catalog));
        let query: Arc<dyn QueryService> = Arc::new(SqliteQueryService::new(dirs.clone()));
        let events = CollectingImportExportEvents::new();
        let sink: Arc<dyn ImportExportEventSink> =
            Arc::clone(&events) as Arc<dyn ImportExportEventSink>;
        let mgr = Arc::new(ImportExportManager::new(dirs, catalog, query, sink));
        (mgr, events)
    }

    /// Same shape as [`manager`], but with an injectable sink so a test can
    /// gate the job thread on a specific progress event.
    fn manager_with_sink(
        root: &std::path::Path,
        sink: Arc<dyn ImportExportEventSink>,
    ) -> Arc<ImportExportManager> {
        let dirs = AppDirs::new(root);
        dirs.ensure().unwrap();
        let catalog = CatalogDb::open(dirs.catalog_db()).unwrap();
        let catalog = Arc::new(Mutex::new(catalog));
        let query: Arc<dyn QueryService> = Arc::new(SqliteQueryService::new(dirs.clone()));
        Arc::new(ImportExportManager::new(dirs, catalog, query, sink))
    }

    /// Blocks the job thread on the first `Progress` event of `kind` until
    /// the test releases it, so the manager can be inspected mid-job. State
    /// events are emitted on the caller's thread (inside `run_job`) and are
    /// never gated -- blocking there would deadlock the test.
    struct GateOnFirstProgress {
        kind: JobKind,
        reached: std::sync::mpsc::Sender<()>,
        release: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    }

    impl ImportExportEventSink for GateOnFirstProgress {
        fn emit(&self, event: ImportExportEvent) {
            if let ImportExportEvent::Progress(p) = &event {
                if p.kind == self.kind {
                    if let Some(rx) = self
                        .release
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .take()
                    {
                        let _ = self.reached.send(());
                        let _ = rx.recv();
                    }
                }
            }
        }
    }

    /// Builds and catalogues a one-file completed scan under `id`, mirroring
    /// `package::tests::build_scan`.
    fn seed_completed_scan(dirs: &AppDirs, catalog: &Mutex<CatalogDb>, id: &str) -> ScanId {
        let scan_id = ScanId::new(id);
        let db = ScanDb::create(
            dirs.scan_db(&scan_id).unwrap(),
            &NewScan {
                scan_id: scan_id.clone(),
                root_display_path: "D:\\Data".into(),
                root_internal_path: "\\\\?\\D:\\Data".into(),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Standard,
                started_at: 1,
                filesystem_type: None,
                volume_identity: None,
            },
        )
        .unwrap();
        let mut writer = ScanWriter::new(db).unwrap();
        writer
            .write_records(&[FileRecord {
                node_id: NodeId(1),
                parent_id: None,
                depth: 0,
                name: "Data".into(),
                display_path: "D:\\Data".into(),
                object_type: ObjectType::Directory,
                logical_size: 0,
                allocated_size: None,
                created_at: None,
                modified_at: None,
                attributes: None,
                reparse_tag: None,
                owner_sid: None,
                file_identity: None,
                hard_link_count: None,
            }])
            .unwrap();
        writer.finalize(ScanState::Completed, 2).unwrap();

        catalog
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upsert_scan(&CatalogScan {
                scan_id: scan_id.clone(),
                display_name: "Data".into(),
                display_path: "D:\\Data".into(),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Standard,
                source: ScanSource::Local,
                state: ScanState::Completed,
                started_at: 1,
                completed_at: Some(2),
                file_count: 1,
                folder_count: 1,
                logical_bytes: 0,
                allocated_bytes: None,
                error_count: 0,
                db_file: format!("scans/{id}.db"),
                phase: None,
                heartbeat_at: None,
                paused_ms: 0,
                failure: None,
                stale_at: None,
            })
            .unwrap();
        scan_id
    }

    #[test]
    fn an_in_flight_package_export_does_not_hold_the_catalog_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let (reached_tx, reached_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let sink: Arc<dyn ImportExportEventSink> = Arc::new(GateOnFirstProgress {
            kind: JobKind::ExportPackage,
            reached: reached_tx,
            release: Mutex::new(Some(release_rx)),
        });
        let mgr = manager_with_sink(tmp.path(), sink);
        let scan_id = seed_completed_scan(&mgr.dirs, &mgr.catalog, "scan-1");

        let dest = tmp.path().join("out.omniscan");
        let mgr_bg = Arc::clone(&mgr);
        let dest_bg = dest.clone();
        let bg = std::thread::spawn(move || {
            mgr_bg.export_package(
                ExportScanRequest {
                    scan_id,
                    include_summary: true,
                },
                dest_bg,
            )
        });

        reached_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("export must reach its writing phase");

        let guard = mgr.catalog.try_lock();
        assert!(
            guard.is_ok(),
            "an export in its streaming phase must not hold the catalog: a scan \
             heartbeat or scan list would block"
        );
        assert_eq!(guard.unwrap().list_scans().unwrap().len(), 1);

        release_tx.send(()).unwrap();
        bg.join().unwrap().unwrap();
        assert!(mgr.sessions.lock().unwrap().is_empty());
        assert!(dest.exists());
    }

    #[test]
    fn an_in_flight_package_import_does_not_hold_the_catalog_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let (reached_tx, reached_rx) = std::sync::mpsc::channel::<()>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let sink: Arc<dyn ImportExportEventSink> = Arc::new(GateOnFirstProgress {
            kind: JobKind::ImportPackage,
            reached: reached_tx,
            release: Mutex::new(Some(release_rx)),
        });
        let mgr = manager_with_sink(tmp.path(), sink);
        let scan_id = seed_completed_scan(&mgr.dirs, &mgr.catalog, "scan-1");

        let pkg = tmp.path().join("out.omniscan");
        mgr.export_package(
            ExportScanRequest {
                scan_id,
                include_summary: true,
            },
            pkg.clone(),
        )
        .unwrap();

        let mgr_bg = Arc::clone(&mgr);
        let pkg_bg = pkg.clone();
        let bg = std::thread::spawn(move || mgr_bg.import_package(pkg_bg));

        reached_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("import must reach its validating phase");

        let guard = mgr.catalog.try_lock();
        assert!(
            guard.is_ok(),
            "an import in its validating phase must not hold the catalog: a scan \
             heartbeat or scan list would block"
        );
        drop(guard);

        release_tx.send(()).unwrap();
        let outcome = bg.join().unwrap().unwrap();

        assert!(mgr
            .catalog
            .lock()
            .unwrap()
            .get_scan(&outcome.scan_id)
            .unwrap()
            .is_some());
        assert_eq!(
            mgr.catalog
                .lock()
                .unwrap()
                .list_recent_imports(10)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn session_is_removed_after_a_job_completes_successfully() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, events) = manager(tmp.path());

        let result = mgr.run_job(JobKind::ExportReport, |_manager, _job_id, _session| {
            Ok(42u64)
        });

        assert_eq!(result.unwrap(), 42);
        assert!(mgr.sessions.lock().unwrap().is_empty());

        let states: Vec<_> = events
            .events()
            .into_iter()
            .filter_map(|e| match e {
                ImportExportEvent::State(p) => Some(p),
                ImportExportEvent::Progress(_) => None,
            })
            .collect();
        assert_eq!(states.len(), 2, "Preparing, then Done");
        assert_eq!(states[0].phase, JobPhase::Preparing);
        assert_eq!(states[1].phase, JobPhase::Done);
    }

    #[test]
    fn a_running_job_is_visible_and_only_one_runs_at_a_time() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, _events) = manager(tmp.path());

        let (started_tx, started_rx) = std::sync::mpsc::channel::<String>();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

        let mgr_bg = Arc::clone(&mgr);
        let bg = std::thread::spawn(move || {
            mgr_bg.run_job(JobKind::ExportPackage, move |_manager, job_id, _session| {
                started_tx.send(job_id.to_string()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            })
        });

        let running_job_id = started_rx.recv().unwrap();
        assert!(mgr.sessions.lock().unwrap().contains_key(&running_job_id));

        let busy = mgr.run_job(JobKind::ImportPackage, |_manager, _job_id, _session| Ok(()));
        assert_eq!(busy.unwrap_err().code, "IMPORT_EXPORT_BUSY");

        release_tx.send(()).unwrap();
        bg.join().unwrap().unwrap();
        assert!(mgr.sessions.lock().unwrap().is_empty());
    }

    #[test]
    fn cancel_stops_a_running_job_and_marks_it_cancelled() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, events) = manager(tmp.path());

        let (job_id_tx, job_id_rx) = std::sync::mpsc::channel::<String>();
        let mgr_bg = Arc::clone(&mgr);
        let bg = std::thread::spawn(move || {
            mgr_bg.run_job(
                JobKind::ImportPackage,
                move |_manager, job_id, session| -> AppResult<()> {
                    job_id_tx.send(job_id.to_string()).unwrap();
                    loop {
                        if session.cancel.is_cancelled() {
                            return Err(AppError::new(
                                ErrorCategory::Operation,
                                "TEST_CANCELLED",
                                "cancelled",
                            ));
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                },
            )
        });

        let job_id = job_id_rx.recv().unwrap();
        mgr.cancel(&job_id).unwrap();
        let result = bg.join().unwrap();

        assert!(result.is_err());
        assert!(mgr.sessions.lock().unwrap().is_empty());

        let last_state = events
            .events()
            .into_iter()
            .filter_map(|e| match e {
                ImportExportEvent::State(p) => Some(p),
                ImportExportEvent::Progress(_) => None,
            })
            .next_back()
            .unwrap();
        assert_eq!(last_state.phase, JobPhase::Cancelled);
    }

    #[test]
    fn cancelling_an_unknown_job_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, _events) = manager(tmp.path());
        assert_eq!(
            mgr.cancel("missing").unwrap_err().code,
            "IMPORT_EXPORT_JOB_NOT_RUNNING"
        );
    }

    #[test]
    fn rapid_progress_calls_only_emit_one_throttled_event() {
        let tmp = tempfile::tempdir().unwrap();
        let (mgr, events) = manager(tmp.path());
        let session = Arc::new(Session {
            cancel: CancellationToken::new(),
            progress: Mutex::new(ImportExportProgress {
                job_id: "job-1".to_string(),
                kind: JobKind::ExportPackage,
                phase: JobPhase::Preparing,
                processed: 0,
                total: None,
                bytes: 0,
            }),
        });

        {
            let mut f = byte_progress_fn(
                &mgr,
                "job-1",
                JobKind::ExportPackage,
                JobPhase::Writing,
                &session,
            );
            f(10, 100);
            f(20, 100);
        }

        assert_eq!(
            session.progress().processed,
            20,
            "session always sees the latest value"
        );
        let progress_events: Vec<_> = events
            .events()
            .into_iter()
            .filter(|e| matches!(e, ImportExportEvent::Progress(_)))
            .collect();
        assert_eq!(
            progress_events.len(),
            1,
            "second call within the throttle window must not emit"
        );
    }
}
