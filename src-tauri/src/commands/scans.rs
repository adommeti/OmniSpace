//! `scans` command family: `list_scans`, `get_scan`, `start_scans`,
//! `cancel_scan`, `pause_scan`, `resume_scan` and `get_scan_diagnostics`.
//! Thin wrappers over `ScanManager` / `scan::api`.

use tauri::State;

use crate::app_state::AppState;
use crate::db::paths::validate_scan_id;
use crate::diagnostics::{scan_diagnostics, ScanDiagnostics};
use crate::domain::ScanId;
use crate::error::{AppError, AppResult};
use crate::scan::{ScanSummary, StartScansRequest, StartScansResponse};

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

pub fn list(state: &AppState) -> AppResult<Vec<ScanSummary>> {
    state.scans.list_summaries()
}

pub fn get(state: &AppState, scan_id: &ScanId) -> AppResult<ScanSummary> {
    validate_scan_id(scan_id)?;
    state.scans.summary(scan_id)
}

pub fn start(state: &AppState, request: &StartScansRequest) -> AppResult<StartScansResponse> {
    crate::scan::start_scans(&state.scans, state.scanners.as_ref(), request)
}

pub fn cancel(state: &AppState, scan_id: &ScanId) -> AppResult<()> {
    validate_scan_id(scan_id)?;
    state.scans.cancel(scan_id).map(|_| ())
}

pub fn pause(state: &AppState, scan_id: &ScanId) -> AppResult<ScanSummary> {
    validate_scan_id(scan_id)?;
    state.scans.pause(scan_id)?;
    state.scans.summary(scan_id)
}

pub fn resume(state: &AppState, scan_id: &ScanId) -> AppResult<ScanSummary> {
    validate_scan_id(scan_id)?;
    state.scans.resume(scan_id)?;
    state.scans.summary(scan_id)
}

/// Live resource/throughput picture for the active-scan dashboard (FR-1400).
pub fn diagnostics(state: &AppState) -> AppResult<ScanDiagnostics> {
    Ok(scan_diagnostics(&state.scans, crate::scan::time::now_ms()))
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
            AppError::internal("SCAN_TASK_FAILED", "Scan command did not complete")
                .with_details(e.to_string())
        })?
}

#[tauri::command]
pub async fn list_scans(state: State<'_, AppState>) -> AppResult<Vec<ScanSummary>> {
    blocking(&state, list).await
}

#[tauri::command]
pub async fn get_scan(state: State<'_, AppState>, scan_id: ScanId) -> AppResult<ScanSummary> {
    blocking(&state, move |s| get(s, &scan_id)).await
}

#[tauri::command]
pub async fn start_scans(
    state: State<'_, AppState>,
    request: StartScansRequest,
) -> AppResult<StartScansResponse> {
    blocking(&state, move |s| start(s, &request)).await
}

#[tauri::command]
pub async fn cancel_scan(state: State<'_, AppState>, scan_id: ScanId) -> AppResult<()> {
    blocking(&state, move |s| cancel(s, &scan_id)).await
}

#[tauri::command]
pub async fn pause_scan(state: State<'_, AppState>, scan_id: ScanId) -> AppResult<ScanSummary> {
    blocking(&state, move |s| pause(s, &scan_id)).await
}

#[tauri::command]
pub async fn resume_scan(state: State<'_, AppState>, scan_id: ScanId) -> AppResult<ScanSummary> {
    blocking(&state, move |s| resume(s, &scan_id)).await
}

#[tauri::command]
pub async fn get_scan_diagnostics(state: State<'_, AppState>) -> AppResult<ScanDiagnostics> {
    blocking(&state, diagnostics).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::domain::{PerformancePreset, ReparsePolicy, ScanProfile, ScanState, TargetKind};
    use crate::scan::{ScanOptionsRequest, ScanTargetRequest};
    use std::sync::Arc;
    use std::time::Duration;

    fn request(paths: &[&str]) -> StartScansRequest {
        StartScansRequest {
            targets: paths
                .iter()
                .map(|p| ScanTargetRequest {
                    display_path: (*p).to_string(),
                    target_kind: TargetKind::LocalFolder,
                    display_name: None,
                    save_location: true,
                })
                .collect(),
            options: ScanOptionsRequest {
                profile: ScanProfile::Standard,
                collect_owner: false,
                collect_allocated_size: true,
                collect_reparse_metadata: true,
                collect_file_identity: true,
                reparse_policy: ReparsePolicy::Never,
                performance_preset: PerformancePreset::Balanced,
                exclusions: vec![],
            },
        }
    }

    fn small_state(tmp: &tempfile::TempDir) -> AppState {
        let mut state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        state.scanners = Arc::new(crate::scan::MockScannerFactory { files: 300 });
        state
    }

    #[test]
    fn start_list_get_cancel_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let state = small_state(&tmp);
        let response = start(&state, &request(&["D:\\Data", "not a path"])).unwrap();
        assert_eq!(response.started.len(), 1);
        assert_eq!(response.rejected.len(), 1);
        assert_eq!(response.rejected[0].error.code, "INVALID_TARGET_PATH");
        let id = response.started[0].scan_id.clone();

        let listed = list(&state).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].display_name, "Data (D:)");

        let final_state = state.scans.wait(&id, Duration::from_secs(60)).unwrap();
        assert!(matches!(
            final_state,
            ScanState::Completed | ScanState::CompletedWithErrors
        ));
        let summary = get(&state, &id).unwrap();
        assert!(summary.file_count > 0);
        assert!(summary.progress.is_none());
        assert!(summary.completed_at.is_some());
        // Idempotent cancel of a finished scan.
        cancel(&state, &id).unwrap();

        // Saved location was persisted without credentials.
        let saved = state
            .catalog
            .lock()
            .unwrap()
            .list_saved_locations()
            .unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].display_path, "D:\\Data");
    }

    #[test]
    fn pause_is_refused_when_the_scan_cannot_honour_it() {
        let tmp = tempfile::tempdir().unwrap();
        let state = small_state(&tmp);
        let response = start(&state, &request(&["D:\\Data"])).unwrap();
        let id = response.started[0].scan_id.clone();
        state.scans.wait(&id, Duration::from_secs(60)).unwrap();
        // Finished scans have nothing to park: an honest error, not a no-op.
        assert_eq!(pause(&state, &id).unwrap_err().code, "SCAN_NOT_PAUSABLE");
        assert_eq!(resume(&state, &id).unwrap_err().code, "SCAN_NOT_PAUSED");
        assert_eq!(
            pause(&state, &ScanId::new("missing")).unwrap_err().code,
            "SCAN_NOT_FOUND"
        );

        let diagnostics = diagnostics(&state).unwrap();
        assert_eq!(diagnostics.running_scans, 0);
        assert!(diagnostics.resources.metadata_workers.capacity >= 1);
        assert_eq!(diagnostics.sessions.len(), 1);
        assert!(diagnostics.sessions[0].metrics.records_written > 0);
    }

    #[test]
    fn invalid_ids_are_rejected_before_lookup() {
        let tmp = tempfile::tempdir().unwrap();
        let state = small_state(&tmp);
        let bad = ScanId::new("../x");
        assert_eq!(get(&state, &bad).unwrap_err().code, "INVALID_SCAN_ID");
        assert_eq!(cancel(&state, &bad).unwrap_err().code, "INVALID_SCAN_ID");
        assert_eq!(
            get(&state, &ScanId::new("missing")).unwrap_err().code,
            "SCAN_NOT_FOUND"
        );
    }
}
