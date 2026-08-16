//! `duplicates` command family: run lifecycle plus the paged, read-only views
//! of a finished run. Thin wrappers over [`crate::duplicates::DuplicateManager`].
//!
//! Nothing here interprets a group: the UI decides what to show, the user
//! decides what to do. No command returns "all groups" or "all members".

use tauri::State;

use crate::app_state::AppState;
use crate::domain::DuplicateRunId;
use crate::duplicates::{
    DuplicateFailureEntry, DuplicateFileEntry, DuplicateGroupEntry, DuplicateRunSummary,
    StartDuplicateRunRequest,
};
use crate::error::{AppError, AppResult};
use crate::query::{Page, PageRequest};

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

pub fn start(
    state: &AppState,
    request: &StartDuplicateRunRequest,
) -> AppResult<DuplicateRunSummary> {
    state.duplicates.start(request.config.clone())
}

pub fn cancel(state: &AppState, run_id: &DuplicateRunId) -> AppResult<()> {
    state.duplicates.cancel(run_id)
}

pub fn list(state: &AppState) -> AppResult<Vec<DuplicateRunSummary>> {
    state.duplicates.list()
}

pub fn get(state: &AppState, run_id: &DuplicateRunId) -> AppResult<DuplicateRunSummary> {
    state.duplicates.summary(run_id)
}

pub fn delete(state: &AppState, run_id: &DuplicateRunId) -> AppResult<()> {
    state.duplicates.delete(run_id)
}

pub fn groups(
    state: &AppState,
    run_id: &DuplicateRunId,
    page: PageRequest,
) -> AppResult<Page<DuplicateGroupEntry>> {
    state.duplicates.open_results(run_id)?.list_groups(page)
}

pub fn group_files(
    state: &AppState,
    run_id: &DuplicateRunId,
    group_id: i64,
    page: PageRequest,
) -> AppResult<Page<DuplicateFileEntry>> {
    if group_id <= 0 {
        return Err(AppError::validation(
            "INVALID_DUPLICATE_GROUP_ID",
            "Group ids are positive integers",
        ));
    }
    state
        .duplicates
        .open_results(run_id)?
        .list_group_files(group_id, page)
}

pub fn failures(
    state: &AppState,
    run_id: &DuplicateRunId,
    page: PageRequest,
) -> AppResult<Page<DuplicateFailureEntry>> {
    state.duplicates.open_results(run_id)?.list_failures(page)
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
            AppError::internal(
                "DUPLICATE_TASK_FAILED",
                "Duplicate command did not complete",
            )
            .with_details(e.to_string())
        })?
}

#[tauri::command]
pub async fn start_duplicate_run(
    state: State<'_, AppState>,
    request: StartDuplicateRunRequest,
) -> AppResult<DuplicateRunSummary> {
    blocking(&state, move |s| start(s, &request)).await
}

#[tauri::command]
pub async fn cancel_duplicate_run(
    state: State<'_, AppState>,
    run_id: DuplicateRunId,
) -> AppResult<()> {
    blocking(&state, move |s| cancel(s, &run_id)).await
}

#[tauri::command]
pub async fn list_duplicate_runs(
    state: State<'_, AppState>,
) -> AppResult<Vec<DuplicateRunSummary>> {
    blocking(&state, list).await
}

#[tauri::command]
pub async fn get_duplicate_run(
    state: State<'_, AppState>,
    run_id: DuplicateRunId,
) -> AppResult<DuplicateRunSummary> {
    blocking(&state, move |s| get(s, &run_id)).await
}

#[tauri::command]
pub async fn delete_duplicate_run(
    state: State<'_, AppState>,
    run_id: DuplicateRunId,
) -> AppResult<()> {
    blocking(&state, move |s| delete(s, &run_id)).await
}

#[tauri::command]
pub async fn get_duplicate_groups(
    state: State<'_, AppState>,
    run_id: DuplicateRunId,
    page: PageRequest,
) -> AppResult<Page<DuplicateGroupEntry>> {
    blocking(&state, move |s| groups(s, &run_id, page)).await
}

#[tauri::command]
pub async fn get_duplicate_group_files(
    state: State<'_, AppState>,
    run_id: DuplicateRunId,
    group_id: i64,
    page: PageRequest,
) -> AppResult<Page<DuplicateFileEntry>> {
    blocking(&state, move |s| group_files(s, &run_id, group_id, page)).await
}

#[tauri::command]
pub async fn get_duplicate_failures(
    state: State<'_, AppState>,
    run_id: DuplicateRunId,
    page: PageRequest,
) -> AppResult<Page<DuplicateFailureEntry>> {
    blocking(&state, move |s| failures(s, &run_id, page)).await
}
