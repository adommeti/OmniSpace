//! The administrator path: one UAC prompt, one root, one operation class
//! (ARCHITECTURE.md §11, ADR-015).
//!
//! The default process stays non-elevated and always will. When a scan records
//! a directory it could not read — `scan_errors` already stores the Win32 code,
//! and `ErrorCategory::for_os_code` already maps `5` to `Permission` — the user
//! may ask for that one folder to be re-read by a separate privileged helper
//! that exits when the task is done. Nothing else about the process changes.
//!
//! **What elevation buys, stated once so nothing below overclaims.** Microsoft
//! does not treat same-desktop elevation as a security boundary, and the app
//! cannot prove the helper it launched is elevated: a medium-integrity process
//! cannot open a high-integrity token, cannot read its memory, and cannot bind
//! the on-disk image to the running one. The strongest honest claim is "I
//! launched this path with `runas`, the call did not return `ERROR_CANCELLED`,
//! and the process handle I hold is the one serving me." What this module
//! therefore delivers is **consent, scope and auditability** — the user sees a
//! prompt, the prompt is tied to one folder and one class of work, and the task
//! record says what happened. It is not a defence against local malware.
//!
//! Layout:
//!
//! * `capability` — what this build can honestly claim (all platforms);
//! * `launch` — where a helper may be launched from, and the pipe name (pure;
//!   the `ShellExecuteEx` call is the one Windows part);
//! * `client` — the one-elevation seam, with a real, a refusing and a fake
//!   implementation;
//! * `task` — the task record, its states and the `elevation://state` event
//!   seam.
//!
//! **Two prohibitions this module is built around.**
//!
//! There is no generic privileged command runner and there never will be. What
//! an elevated OmniSpace process can be asked to do is exactly
//! [`omnispace_helper::protocol::Op`], which in a default build has one variant,
//! and this crate uses those types rather than defining its own copy.
//!
//! Elevation is not reachable from `src/ai/**`. The AI tool context holds three
//! read handles and no elevation client (ADR-014 decision 2), the registry
//! rejects tool names containing `elevate` and `admin`, and adding an elevation
//! capability to AI would need a new ADR and a change to the security
//! invariants — not a change to a test.

pub mod capability;
pub mod client;
pub mod graft;
pub mod index;
pub mod launch;
pub mod task;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use omnispace_helper::protocol::OpClass;
use serde::Serialize;

use crate::domain::ScanId;
use crate::error::{AppError, AppResult, ErrorCategory};
use crate::query::ScanErrorEntry;

pub use capability::{elevation_unavailable, ElevationCapabilities, NON_WINDOWS_REASON};
pub use client::{
    default_client, ElevationClient, ElevationOutcome, ElevationSession, FakeElevationClient,
    FakeOutcome, Gate, UnavailableElevationClient,
};
pub use index::{
    scan_not_finished, ElevationGraft, ElevationIndex, FakeElevationIndex, SqliteElevationIndex,
    ELEVATION_SCAN_NOT_FINISHED,
};
pub use launch::{
    check_helper_path, HelperPathRefusal, LaunchPolicy, HELPER_FILE_NAME, PIPE_NAME_PREFIX,
};
pub use task::{
    CollectingElevationEvents, ElevationEvent, ElevationEventSink, ElevationTask,
    ElevationTaskState, NoopElevationEvents, ELEVATION_STATE_CHANNEL,
};

/// One elevation at a time.
///
/// The same reasoning as `MAX_ACTIVE_OPERATIONS = 1`, sharpened: a UAC prompt
/// describes what it authorises, and two prompts on screen at once cannot be
/// told apart by the person answering them. Batching roots into one prompt
/// would be more convenient and would break the property that a prompt says
/// what it is for (ADR-015 decision 6).
pub const MAX_ACTIVE_ELEVATIONS: usize = 1;

/// Denied paths returned when the caller does not say.
pub const DEFAULT_DENIED_PATH_LIMIT: u32 = 100;

/// Hard ceiling on one `get_denied_paths` answer.
pub const MAX_DENIED_PATHS: u32 = 1_000;

// ---------------------------------------------------------------------------
// What needs elevation
// ---------------------------------------------------------------------------

/// A path the unelevated scan was refused, and why.
///
/// This is a *projection*, not a new record. Every field already exists in the
/// `scan_errors` table that `src/scan/windows/enumerate.rs` has been writing
/// since Phase 3; there is no new table, no migration and no second source of
/// truth about which directories were unreadable. Adding one would create the
/// possibility of the two disagreeing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ElevationDeniedPath {
    pub path: String,
    /// The Win32 code as recorded. Always a permission code by construction —
    /// see [`denied_paths`].
    pub os_code: i32,
    pub message: String,
}

/// Filter scan errors down to the ones elevation could actually fix.
///
/// Classification is delegated to [`ErrorCategory::for_os_code`] rather than
/// re-tested against the literal `5` here. That function is where Win32 codes
/// are interpreted for the whole application, and a second copy of the rule is
/// a second thing to get wrong: a scan error is a candidate for elevation
/// exactly when the rest of the app already calls it a permission failure.
///
/// Duplicate paths collapse: a scan can record the same directory more than
/// once (enumeration and a later stat), and offering the user the same folder
/// twice would make the list look bigger than the problem.
pub fn denied_paths(
    entries: impl IntoIterator<Item = ScanErrorEntry>,
    limit: usize,
) -> Vec<ElevationDeniedPath> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in entries {
        if out.len() >= limit {
            break;
        }
        let Some(code) = entry.os_code else { continue };
        if ErrorCategory::for_os_code(code) != ErrorCategory::Permission {
            continue;
        }
        if !seen.insert(entry.path.clone()) {
            continue;
        }
        out.push(ElevationDeniedPath {
            path: entry.path,
            os_code: code,
            message: entry.message,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// The service
// ---------------------------------------------------------------------------

struct TaskEntry {
    task: ElevationTask,
    session: Option<Arc<dyn ElevationSession>>,
    cancel_requested: bool,
}

/// Owns the elevation client, the task records and nothing else.
///
/// Note what this struct does *not* hold: no catalog, no `OperationManager`, no
/// `AppState`, no secret store. An elevated path that could reach the mutation
/// executor would be the "general privileged command runner" ARCHITECTURE.md
/// §11 prohibits, so the absence is enforced the same way ADR-014 decision 2
/// enforces the AI boundary — by there being no field through which to reach
/// one.
pub struct ElevationService {
    client: Arc<dyn ElevationClient>,
    events: Arc<dyn ElevationEventSink>,
    tasks: Mutex<HashMap<String, TaskEntry>>,
    counter: AtomicU64,
}

impl std::fmt::Debug for ElevationService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ElevationService")
            .field("supported", &self.client.capabilities().supported)
            .finish()
    }
}

impl ElevationService {
    pub fn new(client: Arc<dyn ElevationClient>, events: Arc<dyn ElevationEventSink>) -> Self {
        Self {
            client,
            events,
            tasks: Mutex::new(HashMap::new()),
            counter: AtomicU64::new(0),
        }
    }

    fn tasks(&self) -> MutexGuard<'_, HashMap<String, TaskEntry>> {
        self.tasks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn capabilities(&self) -> ElevationCapabilities {
        self.client.capabilities()
    }

    /// Snapshot of one task.
    pub fn get(&self, task_id: &str) -> AppResult<ElevationTask> {
        self.tasks()
            .get(task_id)
            .map(|entry| entry.task.clone())
            .ok_or_else(|| {
                AppError::validation("ELEVATION_TASK_NOT_FOUND", "No such elevated task.")
                    .with_details(task_id.to_string())
            })
    }

    fn emit(&self, task: &ElevationTask) {
        self.events.emit(ElevationEvent::new(task.clone()));
    }

    /// Record a state change and publish it, holding the lock for the update
    /// only. Returns the snapshot that was published.
    fn transition(
        &self,
        task_id: &str,
        change: impl FnOnce(&mut TaskEntry),
    ) -> AppResult<ElevationTask> {
        let updated = {
            let mut tasks = self.tasks();
            let entry = tasks.get_mut(task_id).ok_or_else(|| {
                AppError::internal("ELEVATION_TASK_NOT_FOUND", "No such elevated task.")
            })?;
            change(entry);
            entry.task.clone()
        };
        self.emit(&updated);
        Ok(updated)
    }

    /// Request one elevated enumeration of `root` for `scan_id`.
    ///
    /// Blocks until the helper has exited, exactly as `execute_operation` does:
    /// the caller is on the blocking pool and the UI follows
    /// [`ELEVATION_STATE_CHANNEL`]. Returns `Ok` for every outcome the user can
    /// cause — including declining — and `Err` only when no task could be
    /// created at all.
    ///
    /// Scan existence, and whether the scan has finished, are checked by
    /// `commands::elevation::start` before this is called; this service holds
    /// no catalog. `index` is where the enumerated entries actually land — a
    /// parameter rather than a field for the same reason: this struct's own
    /// docs promise it holds nothing that could reach a scan database.
    pub fn start(
        &self,
        scan_id: ScanId,
        root: String,
        now_ms: i64,
        index: &dyn ElevationIndex,
    ) -> AppResult<ElevationTask> {
        let capabilities = self.capabilities();
        if !capabilities.supported {
            return Err(elevation_unavailable(
                capabilities
                    .reason
                    .unwrap_or_else(|| NON_WINDOWS_REASON.to_string()),
            ));
        }
        if root.trim().is_empty() {
            return Err(AppError::validation(
                "ELEVATION_ROOT_REQUIRED",
                "An elevated task needs the folder it is for.",
            ));
        }

        let task_id = {
            let mut tasks = self.tasks();
            let active = tasks
                .values()
                .filter(|e| !e.task.state.is_terminal())
                .count();
            if active >= MAX_ACTIVE_ELEVATIONS {
                return Err(AppError::validation(
                    "ELEVATION_TASK_ACTIVE",
                    "Another elevated task is already waiting for consent.",
                )
                .with_details(
                    "One prompt at a time: a UAC dialog has to describe what it authorises, and \
                     two at once cannot be told apart by the person answering them.",
                ));
            }
            let task_id = new_task_id(self.counter.fetch_add(1, Ordering::SeqCst), now_ms);
            tasks.insert(
                task_id.clone(),
                TaskEntry {
                    task: ElevationTask::requesting(
                        task_id.clone(),
                        scan_id.clone(),
                        root.clone(),
                        now_ms,
                    ),
                    session: None,
                    cancel_requested: false,
                },
            );
            task_id
        };
        self.emit(&self.get(&task_id)?);

        // The authority of this elevation is decided here and nowhere else:
        // one root, one class (ADR-015 decision 6). `Enumerate` is not a
        // parameter because a default build has no other class to offer.
        let outcome = self.client.start_enumeration(&root, OpClass::Enumerate);

        let session = match outcome {
            Err(err) => {
                return self.transition(&task_id, |entry| entry.task.failed(err, now_ms));
            }
            Ok(ElevationOutcome::Declined) => {
                return self.transition(&task_id, |entry| entry.task.declined(now_ms));
            }
            Ok(ElevationOutcome::Consented(session)) => Arc::<dyn ElevationSession>::from(session),
        };

        self.transition(&task_id, |entry| {
            entry.session = Some(Arc::clone(&session));
            entry.task.running();
        })?;

        // Opened after consent, not before: opening can fail for reasons no
        // UAC prompt can prevent (the scan finished, or the root's row is
        // gone, between `commands::elevation::start`'s check and now), and a
        // helper the user already consented to must not be left running for
        // a graft that will never receive anything.
        let mut graft = match index.open(&scan_id, &root) {
            Ok(graft) => graft,
            Err(err) => {
                session.cancel();
                let finished_at = crate::scan::time::now_ms();
                return self.transition(&task_id, |entry| {
                    entry.session = None;
                    entry.task.failed(err, finished_at);
                });
            }
        };

        let result = session.run(graft.sink());
        let entries_seen = graft.entries_seen();
        let cancelled = self
            .tasks()
            .get(&task_id)
            .is_some_and(|entry| entry.cancel_requested);
        let finished_at = crate::scan::time::now_ms();
        // Re-finalizing runs regardless of outcome: rows the walk already
        // batched into the sink are committed either way, and a scan that
        // never gets its indexes/totals rebuilt would serve stale aggregates
        // for every row this session did manage to write (issue #27).
        let finish_result = graft.finish(finished_at);

        self.transition(&task_id, |entry| {
            entry.session = None;
            // `completed` sets this too, but `failed`/`cancelled` do not take
            // a count of their own — this is what makes the count survive
            // either of those transitions.
            entry.task.record_entries(entries_seen);
            match (&result, &finish_result, cancelled) {
                // A cancelled session reports whatever the OS made of being
                // terminated; what the user needs to read is that they stopped
                // it, so the cancellation wins over that message. But a
                // failure re-finalizing the scan is a second, independent
                // problem (issue #27) and must not vanish just because the
                // task still reads as cancelled — it rides along as this
                // task's one `failure`, the only place left for it.
                (_, _, true) => entry
                    .task
                    .cancelled(finish_result.as_ref().err().cloned(), finished_at),
                // The session's own error is the headline either way; a
                // finalize failure on top of it is folded into `details`
                // rather than replacing it or being dropped.
                (Err(err), _, false) => entry.task.failed(
                    fold_finish_failure(err.clone(), &finish_result),
                    finished_at,
                ),
                (Ok(()), Err(err), false) => entry.task.failed(err.clone(), finished_at),
                (Ok(()), Ok(()), false) => entry.task.completed(entries_seen, finished_at),
            }
        })
    }

    /// Stop an elevated task.
    ///
    /// A task still in `requesting` cannot be stopped from here and says so: the
    /// UAC dialog belongs to the secure desktop and only the user can dismiss
    /// it. Pretending otherwise would leave the UI showing a cancelled task with
    /// a prompt still on screen.
    pub fn cancel(&self, task_id: &str) -> AppResult<ElevationTask> {
        let (session, snapshot) = {
            let mut tasks = self.tasks();
            let entry = tasks.get_mut(task_id).ok_or_else(|| {
                AppError::validation("ELEVATION_TASK_NOT_FOUND", "No such elevated task.")
                    .with_details(task_id.to_string())
            })?;
            if entry.task.state.is_terminal() {
                return Ok(entry.task.clone());
            }
            if entry.task.state == ElevationTaskState::Requesting {
                return Err(AppError::validation(
                    "ELEVATION_PROMPT_NOT_CANCELLABLE",
                    "The Windows consent prompt can only be answered by the user.",
                )
                .with_details(
                    "Dismiss the User Account Control dialog to decline; the task then ends as \
                     declined.",
                ));
            }
            entry.cancel_requested = true;
            (entry.session.clone(), entry.task.clone())
        };
        if let Some(session) = session {
            session.cancel();
        }
        Ok(snapshot)
    }
}

/// Same shape as `operations::plan::new_operation_id`: readable, sortable by
/// time, and unique within a process without a UUID dependency.
fn new_task_id(counter: u64, now_ms: i64) -> String {
    format!("el-{now_ms:x}-{:03x}", counter & 0xfff)
}

/// Folds a `graft.finish()` failure into `err`, the error a failed session
/// already produced, so re-finalizing on top of an already-failing session
/// never silently loses the second failure (issue #27: scan errors are
/// preserved, never silently skipped, and a stale scan's aggregates are the
/// same kind of gap). `err` stays the headline message — the session is why
/// the task failed — the finalize failure is appended to `details` instead
/// of replacing it.
fn fold_finish_failure(mut err: AppError, finish_result: &AppResult<()>) -> AppError {
    if let Err(finish_err) = finish_result {
        let extra = format!(
            "Re-finalizing the scan afterwards also failed: {}",
            finish_err.message
        );
        err.details = Some(match err.details.take() {
            Some(existing) => format!("{existing}\n{extra}"),
            None => extra,
        });
    }
    err
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn error(path: &str, os_code: Option<i32>) -> ScanErrorEntry {
        ScanErrorEntry {
            error_id: 1,
            node_id: None,
            path: path.to_string(),
            phase: "enumerate".to_string(),
            os_code,
            message: "denied".to_string(),
        }
    }

    fn service(
        client: Arc<dyn ElevationClient>,
    ) -> (Arc<ElevationService>, Arc<CollectingElevationEvents>) {
        let events = CollectingElevationEvents::new();
        let service = Arc::new(ElevationService::new(
            client,
            Arc::clone(&events) as Arc<dyn ElevationEventSink>,
        ));
        (service, events)
    }

    // ----- denied paths ----------------------------------------------------

    #[test]
    fn only_permission_failures_are_offered_for_elevation() {
        let entries = vec![
            error("C:\\System Volume Information", Some(5)),
            error("C:\\gone", Some(2)),
            error("\\\\server\\share", Some(53)),
            error("C:\\unknown", None),
        ];
        let denied = denied_paths(entries, 10);
        assert_eq!(denied.len(), 1);
        assert_eq!(denied[0].path, "C:\\System Volume Information");
        assert_eq!(denied[0].os_code, 5);
        assert_eq!(denied[0].message, "denied");
    }

    /// The classification comes from one place. Every code the application
    /// already calls a permission failure is offered for elevation, and every
    /// code it does not is left out — so the two cannot drift apart.
    #[test]
    fn the_permission_rule_is_the_applications_own() {
        for code in 0..2_000 {
            let offered = denied_paths(vec![error("C:\\x", Some(code))], 10).len();
            let permission = ErrorCategory::for_os_code(code) == ErrorCategory::Permission;
            assert_eq!(offered == 1, permission, "os code {code}");
        }
        assert_eq!(ErrorCategory::for_os_code(5), ErrorCategory::Permission);
    }

    #[test]
    fn the_same_folder_is_offered_once() {
        let entries = vec![error("C:\\a", Some(5)), error("C:\\a", Some(5))];
        assert_eq!(denied_paths(entries, 10).len(), 1);
    }

    #[test]
    fn the_limit_is_honoured() {
        let entries: Vec<_> = (0..50)
            .map(|i| error(&format!("C:\\{i}"), Some(5)))
            .collect();
        assert_eq!(denied_paths(entries, 7).len(), 7);
    }

    // ----- lifecycle -------------------------------------------------------

    #[test]
    fn a_consented_task_runs_to_completion_and_reports_every_state() {
        let (service, events) = service(Arc::new(FakeElevationClient::enumerating(9)));
        let task = service
            .start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
            .unwrap();
        assert_eq!(task.state, ElevationTaskState::Completed);
        assert_eq!(task.entries_seen, 9);
        assert_eq!(
            events.states(),
            vec![
                ElevationTaskState::Requesting,
                ElevationTaskState::Running,
                ElevationTaskState::Completed
            ]
        );
    }

    /// The acceptance criterion of ADR-015 decision 1: dismissing the prompt is
    /// an outcome the UI renders, not an error it apologises for.
    #[test]
    fn declining_the_prompt_is_a_normal_outcome() {
        let (service, events) = service(Arc::new(FakeElevationClient::scripted(vec![
            FakeOutcome::Declined,
        ])));
        let task = service
            .start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
            .expect("declining must not surface as an error");
        assert_eq!(task.state, ElevationTaskState::Declined);
        assert_eq!(task.failure, None);
        assert!(task.completed_at.is_some());
        assert_eq!(
            events.states(),
            vec![ElevationTaskState::Requesting, ElevationTaskState::Declined],
            "a declined task never entered `running`"
        );
    }

    #[test]
    fn a_failed_launch_leaves_a_failed_task_rather_than_a_silent_nothing() {
        let (service, events) = service(Arc::new(FakeElevationClient::scripted(vec![
            FakeOutcome::LaunchFailed("helper missing".into()),
        ])));
        let task = service
            .start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
            .unwrap();
        assert_eq!(task.state, ElevationTaskState::Failed);
        assert_eq!(
            task.failure.as_ref().map(|f| f.code.as_str()),
            Some("ELEVATION_UNAVAILABLE")
        );
        assert_eq!(events.states().last(), Some(&ElevationTaskState::Failed));
    }

    #[test]
    fn a_session_failure_is_reported_with_its_reason() {
        let (service, _) = service(Arc::new(FakeElevationClient::scripted(vec![
            FakeOutcome::Failed("the helper exited with code 13".into()),
        ])));
        let task = service
            .start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
            .unwrap();
        assert_eq!(task.state, ElevationTaskState::Failed);
        assert_eq!(
            task.failure.as_ref().and_then(|f| f.details.as_deref()),
            Some("the helper exited with code 13")
        );
    }

    /// Issue #27: a session failure is the headline, but a `graft.finish()`
    /// failure on top of it must not silently vanish — it rides along in
    /// `details` rather than being dropped.
    #[test]
    fn a_finalize_failure_on_top_of_a_session_failure_is_not_lost() {
        let (service, _) = service(Arc::new(FakeElevationClient::scripted(vec![
            FakeOutcome::Failed("the helper exited with code 13".into()),
        ])));
        let index = FakeElevationIndex::failing_finish(AppError::internal(
            "SCAN_FINALIZE_FAILED",
            "could not rebuild totals",
        ));
        let task = service
            .start(ScanId::new("scan-1"), "C:\\Windows".into(), 1_000, &index)
            .unwrap();
        assert_eq!(task.state, ElevationTaskState::Failed);
        let details = task
            .failure
            .as_ref()
            .and_then(|f| f.details.as_deref())
            .expect("a failure must still be recorded");
        assert!(
            details.contains("the helper exited with code 13"),
            "the session's own reason must stay, not be replaced: {details}"
        );
        assert!(
            details.contains("could not rebuild totals"),
            "the finalize failure must not be lost: {details}"
        );
    }

    /// Issue #27: a cancelled task still reads as cancelled, but a
    /// `graft.finish()` failure that happens while wrapping up a
    /// cancellation must not vanish just because there is no session error
    /// to attach it to.
    #[test]
    fn a_finalize_failure_after_cancellation_is_not_lost() {
        let client = Arc::new(FakeElevationClient::enumerating(5).blocking_sessions());
        let (service, events) = service(Arc::clone(&client) as Arc<dyn ElevationClient>);
        let index = FakeElevationIndex::failing_finish(AppError::internal(
            "SCAN_FINALIZE_FAILED",
            "could not rebuild totals",
        ));

        let runner = Arc::clone(&service);
        let handle = std::thread::spawn(move || {
            runner.start(ScanId::new("scan-1"), "C:\\Windows".into(), 1_000, &index)
        });

        wait_until("the task never reached `running`", || {
            events.states().contains(&ElevationTaskState::Running)
        });
        let task_id = events.events()[0].task.task_id.clone();
        service.cancel(&task_id).unwrap();

        let task = handle.join().expect("start thread panicked").unwrap();
        assert_eq!(
            task.state,
            ElevationTaskState::Cancelled,
            "the cancellation is still what happened, not a failure"
        );
        assert_eq!(
            task.failure.as_ref().map(|f| f.code.as_str()),
            Some("SCAN_FINALIZE_FAILED"),
            "the finalize failure must still be on the record, not discarded"
        );
    }

    /// Authority is fixed at launch: the root and the class the service passed
    /// are the ones that go on the helper's command line (ADR-015 decision 6).
    #[test]
    fn one_elevation_is_one_root_and_one_operation_class() {
        let client = Arc::new(FakeElevationClient::enumerating(1));
        let (service, _) = service(Arc::clone(&client) as Arc<dyn ElevationClient>);
        service
            .start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
            .unwrap();
        service
            .start(
                ScanId::new("scan-1"),
                "C:\\Program Files".into(),
                2_000,
                &FakeElevationIndex::new(),
            )
            .unwrap();
        assert_eq!(
            client.calls(),
            vec![
                ("C:\\Windows".to_string(), OpClass::Enumerate),
                ("C:\\Program Files".to_string(), OpClass::Enumerate),
            ],
            "two roots must mean two separately bounded elevations"
        );
    }

    #[test]
    fn an_unsupported_platform_refuses_before_creating_a_task() {
        let (service, events) = service(Arc::new(UnavailableElevationClient::non_windows()));
        let err = service
            .start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
            .expect_err("must refuse");
        assert_eq!(err.code, "ELEVATION_UNAVAILABLE");
        assert!(events.events().is_empty(), "no task, no events");
    }

    #[test]
    fn a_root_is_required() {
        let (service, _) = service(Arc::new(FakeElevationClient::enumerating(1)));
        let err = service
            .start(
                ScanId::new("scan-1"),
                "   ".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
            .expect_err("must refuse");
        assert_eq!(err.code, "ELEVATION_ROOT_REQUIRED");
    }

    #[test]
    fn an_unknown_task_is_a_validation_error_not_a_panic() {
        let (service, _) = service(Arc::new(FakeElevationClient::enumerating(1)));
        assert_eq!(
            service.get("nope").unwrap_err().code,
            "ELEVATION_TASK_NOT_FOUND"
        );
        assert_eq!(
            service.cancel("nope").unwrap_err().code,
            "ELEVATION_TASK_NOT_FOUND"
        );
    }

    #[test]
    fn cancelling_a_finished_task_is_idempotent() {
        let (service, _) = service(Arc::new(FakeElevationClient::enumerating(4)));
        let task = service
            .start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
            .unwrap();
        let again = service.cancel(&task.task_id).unwrap();
        assert_eq!(again.state, ElevationTaskState::Completed);
        assert_eq!(again.entries_seen, 4);
    }

    /// Wait for `predicate` or fail: a deadline rather than an unbounded spin,
    /// so a regression that never reaches the state fails the test instead of
    /// hanging the suite.
    fn wait_until(label: &str, mut predicate: impl FnMut() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !predicate() {
            assert!(std::time::Instant::now() < deadline, "timed out: {label}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    #[test]
    fn a_running_task_can_be_stopped_and_says_the_user_stopped_it() {
        let client = Arc::new(FakeElevationClient::enumerating(5).blocking_sessions());
        let (service, events) = service(Arc::clone(&client) as Arc<dyn ElevationClient>);

        let runner = Arc::clone(&service);
        let handle = std::thread::spawn(move || {
            runner.start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
        });

        wait_until("the task never reached `running`", || {
            events.states().contains(&ElevationTaskState::Running)
        });
        let task_id = events.events()[0].task.task_id.clone();
        let snapshot = service.cancel(&task_id).unwrap();
        assert_eq!(snapshot.state, ElevationTaskState::Running);

        let task = handle.join().expect("start thread panicked").unwrap();
        assert_eq!(
            task.state,
            ElevationTaskState::Cancelled,
            "a stopped task must not be reported as an OS failure"
        );
        assert_eq!(
            task.failure, None,
            "the user stopped it; there is no error to explain"
        );
        assert_eq!(events.states().last(), Some(&ElevationTaskState::Cancelled));
        assert!(client.was_cancelled());
    }

    /// The consent dialog lives on the secure desktop. Reporting a task as
    /// cancelled while its prompt is still on screen would be a lie the user
    /// can see (ADR-015 decision 1).
    #[test]
    fn a_prompt_that_is_still_on_screen_cannot_be_cancelled_from_here() {
        let gate = Gate::new();
        let client = Arc::new(
            FakeElevationClient::scripted(vec![FakeOutcome::Declined])
                .with_prompt_gate(Arc::clone(&gate)),
        );
        let (service, events) = service(client as Arc<dyn ElevationClient>);

        let runner = Arc::clone(&service);
        let handle = std::thread::spawn(move || {
            runner.start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
        });

        wait_until("the task never reached `requesting`", || {
            !events.events().is_empty()
        });
        let task_id = events.events()[0].task.task_id.clone();
        let err = service.cancel(&task_id).expect_err("must refuse");
        assert_eq!(err.code, "ELEVATION_PROMPT_NOT_CANCELLABLE");

        gate.open();
        let task = handle.join().expect("start thread panicked").unwrap();
        assert_eq!(task.state, ElevationTaskState::Declined);
    }

    /// One prompt at a time (ADR-015 decision 6).
    #[test]
    fn a_second_elevation_is_refused_while_one_is_waiting_for_consent() {
        let gate = Gate::new();
        let client =
            Arc::new(FakeElevationClient::enumerating(1).with_prompt_gate(Arc::clone(&gate)));
        let (service, events) = service(client as Arc<dyn ElevationClient>);

        let runner = Arc::clone(&service);
        let handle = std::thread::spawn(move || {
            runner.start(
                ScanId::new("scan-1"),
                "C:\\Windows".into(),
                1_000,
                &FakeElevationIndex::new(),
            )
        });
        wait_until("the first task never started", || {
            !events.events().is_empty()
        });

        let err = service
            .start(
                ScanId::new("scan-1"),
                "C:\\Program Files".into(),
                2_000,
                &FakeElevationIndex::new(),
            )
            .expect_err("a second prompt must be refused");
        assert_eq!(err.code, "ELEVATION_TASK_ACTIVE");
        assert_eq!(MAX_ACTIVE_ELEVATIONS, 1);

        gate.open();
        handle.join().expect("start thread panicked").unwrap();
    }

    #[test]
    fn task_ids_are_unique_within_a_process() {
        let ids: HashSet<_> = (0..64).map(|i| new_task_id(i, 1_000)).collect();
        assert_eq!(ids.len(), 64);
    }

    /// The service must not be constructible with anything that could reach the
    /// mutation executor; the only way to assert that here is that its
    /// constructor takes exactly two handles, neither of which is `AppState`.
    #[test]
    fn the_service_is_built_from_a_client_and_a_sink_and_nothing_else() {
        let service = ElevationService::new(
            Arc::new(UnavailableElevationClient::non_windows()),
            Arc::new(NoopElevationEvents),
        );
        assert!(!service.capabilities().supported);
        assert!(format!("{service:?}").contains("supported"));
    }
}
