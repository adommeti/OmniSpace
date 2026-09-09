//! `elevation` command family: ask what this build can do, list the folders the
//! unelevated scan was refused, request one elevated re-read, and stop it.
//!
//! Four commands, and deliberately no fifth. There is no command here that
//! takes a verb, a command line or a destination — the whole of what an
//! elevated OmniSpace process can be asked to do is
//! [`omnispace_helper::protocol::Op`], which in a default build has one
//! variant (ADR-015 decisions 5 and 10). ARCHITECTURE.md §11 and
//! SECURITY_AND_PRIVACY.md §2 each state the prohibition — "do not create a
//! general privileged command runner", "do not expose a generic privileged
//! shell" — and this transport layer is where it would be broken first.
//!
//! `get_denied_paths` is a pure query. The rows it reads have been written by
//! `src/scan/windows/enumerate.rs` into `scan_errors` since Phase 3, complete
//! with the Win32 code; there is no new table and no migration, because a
//! second record of "which folders were unreadable" could disagree with the
//! first.

use tauri::State;

use crate::app_state::AppState;
use crate::domain::ScanId;
use crate::elevation::{
    denied_paths, ElevationCapabilities, ElevationDeniedPath, ElevationTask, MAX_DENIED_PATHS,
};
use crate::error::{AppError, AppResult, ErrorCategory};
use crate::query::{PageRequest, QueryService, ScanErrorEntry, MAX_PAGE_SIZE};

/// Ceiling on `scan_errors` rows examined while filtering to permission
/// failures.
///
/// A scan of a badly-permissioned share can record hundreds of thousands of
/// errors, and this answer feeds a list the user picks a folder from — it is a
/// starting point, not an inventory. Bounding the read keeps the command
/// answering in constant time rather than in proportion to the worst scan the
/// user ever ran.
const MAX_ERROR_ROWS_SCANNED: usize = 20_000;

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

pub fn capabilities(state: &AppState) -> AppResult<ElevationCapabilities> {
    Ok(state.elevation.capabilities())
}

/// Folders this scan could not read, newest first, that an elevated re-read
/// could plausibly fix.
pub fn denied(
    state: &AppState,
    scan_id: &ScanId,
    limit: u32,
) -> AppResult<Vec<ElevationDeniedPath>> {
    let limit = limit.clamp(1, MAX_DENIED_PATHS) as usize;
    let mut rows: Vec<ScanErrorEntry> = Vec::new();
    let mut offset = 0u64;
    while rows.len() < MAX_ERROR_ROWS_SCANNED {
        let page = state.query.scan_errors(
            scan_id,
            PageRequest {
                offset,
                limit: MAX_PAGE_SIZE,
            },
        )?;
        let fetched = page.items.len();
        rows.extend(page.items);
        offset += fetched as u64;
        if fetched < MAX_PAGE_SIZE as usize {
            break;
        }
    }
    Ok(denied_paths(rows, limit))
}

pub fn start(state: &AppState, scan_id: ScanId, root: String) -> AppResult<ElevationTask> {
    // An unknown or unfinished scan is refused before any task exists and
    // before the UAC prompt is raised. The lookup lives here, not in
    // `ElevationService`, which holds no catalog by design (see its struct
    // docs). The catalog lock is released before the service takes its own
    // `tasks` lock. `elevation::index::SqliteElevationIndex::open` revalidates
    // the same "must be terminal" rule when it actually opens the scan's
    // database — this check only spares the user a UAC prompt for a scan that
    // would refuse it a moment later.
    {
        let catalog = state
            .catalog
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let row = catalog.get_scan(&scan_id)?.ok_or_else(|| {
            AppError::validation("ELEVATION_SCAN_NOT_FOUND", "That scan does not exist.")
                .with_details(scan_id.to_string())
        })?;
        if !row.state.is_terminal() {
            return Err(crate::elevation::scan_not_finished());
        }
    }
    let index = crate::elevation::SqliteElevationIndex::new(
        state.dirs.clone(),
        std::sync::Arc::clone(&state.catalog),
        std::sync::Arc::clone(&state.query),
    );
    state
        .elevation
        .start(scan_id, root, crate::scan::time::now_ms(), &index)
}

pub fn cancel(state: &AppState, task_id: &str) -> AppResult<ElevationTask> {
    state.elevation.cancel(task_id)
}

// ---------------------------------------------------------------------------
// Tauri command wrappers (names mirrored in `src/lib/tauri/invoke.ts`)
// ---------------------------------------------------------------------------

async fn blocking<T, F>(state: &State<'_, AppState>, f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&AppState) -> AppResult<T> + Send + 'static,
{
    let snapshot = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&snapshot))
        .await
        .map_err(|e| {
            AppError::new(
                ErrorCategory::Internal,
                "ELEVATION_TASK_FAILED",
                "The elevated task did not complete",
            )
            .with_details(e.to_string())
        })?
}

#[tauri::command]
pub async fn get_elevation_capabilities(
    state: State<'_, AppState>,
) -> AppResult<ElevationCapabilities> {
    blocking(&state, capabilities).await
}

#[tauri::command]
pub async fn get_denied_paths(
    state: State<'_, AppState>,
    scan_id: ScanId,
    limit: u32,
) -> AppResult<Vec<ElevationDeniedPath>> {
    blocking(&state, move |s| denied(s, &scan_id, limit)).await
}

#[tauri::command]
pub async fn start_elevated_scan(
    state: State<'_, AppState>,
    scan_id: ScanId,
    root: String,
) -> AppResult<ElevationTask> {
    blocking(&state, move |s| start(s, scan_id, root)).await
}

#[tauri::command]
pub async fn cancel_elevated_task(
    state: State<'_, AppState>,
    task_id: String,
) -> AppResult<ElevationTask> {
    blocking(&state, move |s| cancel(s, &task_id)).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    #[cfg(not(windows))]
    use crate::db::CatalogScan;
    #[cfg(not(windows))]
    use crate::domain::{ScanPhase, ScanProfile, ScanSource, ScanState, TargetKind};
    use crate::elevation::ElevationTaskState;

    fn state() -> (tempfile::TempDir, AppState) {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        (tmp, state)
    }

    /// Mirrors the fixture in `db::catalog::tests::scan` — a minimal, fully
    /// populated, *terminal* catalogued scan row (callers that specifically
    /// want a still-running one override `.state`). Only the off-Windows
    /// refusal tests seed a scan, so the fixture is gated with them to keep
    /// the Windows test build free of dead code.
    #[cfg(not(windows))]
    fn catalogued_scan(id: &str) -> CatalogScan {
        CatalogScan {
            scan_id: ScanId::new(id),
            display_name: format!("Scan {id}"),
            display_path: "D:\\Data".into(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Admin,
            source: ScanSource::Local,
            state: ScanState::Completed,
            started_at: 1_000,
            completed_at: Some(2_000),
            file_count: 0,
            folder_count: 0,
            logical_bytes: 0,
            allocated_bytes: None,
            error_count: 0,
            db_file: format!("scans/{id}.db"),
            phase: Some(ScanPhase::Enumerating),
            heartbeat_at: Some(1_000),
            paused_ms: 0,
            failure: None,
            stale_at: None,
        }
    }

    #[cfg(not(windows))]
    fn seed_scan(state: &AppState, id: &str) {
        state
            .catalog
            .lock()
            .unwrap()
            .upsert_scan(&catalogued_scan(id))
            .unwrap();
    }

    /// On the development platform the capability probe must say "no" and say
    /// why, not quietly report a build that cannot elevate as one that can.
    #[cfg(not(windows))]
    #[test]
    fn the_capability_probe_refuses_loudly_off_windows() {
        let (_tmp, state) = state();
        let caps = capabilities(&state).unwrap();
        assert!(!caps.supported);
        assert!(caps.reason.is_some_and(|r| r.len() > 30));
        assert!(!caps.signed);
        assert!(!caps.write_verbs_enabled);
        assert_eq!(caps.helper_path, None);
    }

    /// The scan lookup happens before the capability guard, so it runs (and
    /// is tested) on every platform, not only Windows.
    #[test]
    fn starting_an_elevated_scan_for_an_unknown_scan_is_a_validation_error() {
        let (_tmp, state) = state();
        let err = start(&state, ScanId::new("no-such-scan"), "C:\\Windows".into()).unwrap_err();
        assert_eq!(err.code, "ELEVATION_SCAN_NOT_FOUND");
        assert_eq!(err.category, ErrorCategory::Validation);
        assert_eq!(err.message, "That scan does not exist.");
        assert_eq!(err.details.as_deref(), Some("no-such-scan"));
    }

    // Refusal order is: scan lookup -> scan finished -> capability -> root ->
    // active-task ceiling. The mock backend (src/lib/backend/mock/elevation.ts)
    // mirrors the same order.
    #[cfg(not(windows))]
    #[test]
    fn starting_an_elevated_scan_off_windows_is_a_stated_refusal() {
        let (_tmp, state) = state();
        seed_scan(&state, "scan-1"); // `catalogued_scan` is already terminal
        let err = start(&state, ScanId::new("scan-1"), "C:\\Windows".into()).unwrap_err();
        assert_eq!(err.code, "ELEVATION_UNAVAILABLE");
    }

    /// A scan still in progress is refused before the platform capability is
    /// even checked — no UAC prompt for a scan database an elevation would
    /// only refuse to attach to a moment later.
    #[cfg(not(windows))]
    #[test]
    fn starting_an_elevated_scan_for_one_still_running_is_refused() {
        let (_tmp, state) = state();
        let mut running = catalogued_scan("scan-1");
        running.state = ScanState::Running;
        state.catalog.lock().unwrap().upsert_scan(&running).unwrap();
        let err = start(&state, ScanId::new("scan-1"), "C:\\Windows".into()).unwrap_err();
        assert_eq!(err.code, "ELEVATION_SCAN_NOT_FINISHED");
        assert_eq!(err.category, ErrorCategory::Validation);
    }

    #[test]
    fn cancelling_an_unknown_task_is_a_validation_error() {
        let (_tmp, state) = state();
        let err = cancel(&state, "el-nope").unwrap_err();
        assert_eq!(err.code, "ELEVATION_TASK_NOT_FOUND");
        assert_eq!(err.category, ErrorCategory::Validation);
    }

    #[test]
    fn denied_paths_for_an_unknown_scan_surfaces_the_query_services_error() {
        let (_tmp, state) = state();
        assert!(denied(&state, &ScanId::new("no-such-scan"), 10).is_err());
    }

    /// The DTO the frontend consumes. Asserted here because the command layer
    /// is the contract boundary.
    #[test]
    fn the_denied_path_dto_is_camel_case() {
        let json = serde_json::to_value(ElevationDeniedPath {
            path: "C:\\System Volume Information".into(),
            os_code: 5,
            message: "Access is denied.".into(),
        })
        .unwrap();
        assert_eq!(json["path"], "C:\\System Volume Information");
        assert_eq!(json["osCode"], 5);
        assert_eq!(json["message"], "Access is denied.");
    }

    #[test]
    fn a_task_dto_round_trips_the_states_the_ui_switches_on() {
        let mut task = ElevationTask::requesting("el-1", ScanId::new("s"), "C:\\x", 1);
        task.declined(2);
        let json = serde_json::to_value(&task).unwrap();
        assert_eq!(json["state"], "declined");
        assert_eq!(task.state, ElevationTaskState::Declined);
    }
}
