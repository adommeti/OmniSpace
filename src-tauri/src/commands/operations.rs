//! `operations` command family: preview, execute, cancel and read the journal.
//! Thin wrappers over [`crate::operations::OperationManager`].
//!
//! There is no command that mutates a path directly. Every mutation goes
//! through a plan that was previewed under an id the UI has to hand back, so
//! nothing can be executed that was not described to the user first.

use tauri::State;

use crate::app_state::AppState;
use crate::db::CatalogOperationItem;
use crate::domain::OperationId;
use crate::error::{AppError, AppResult};
use crate::operations::api::OperationCapabilities;
use crate::operations::{OperationPlan, OperationPreview, OperationRecord};
use crate::query::{Page, PageRequest};

/// Journal rows one page of the history view asks for.
const DEFAULT_JOURNAL_LIMIT: u32 = 100;

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

pub fn capabilities(state: &AppState, for_path: Option<&str>) -> AppResult<OperationCapabilities> {
    Ok(state.operations.capabilities(for_path))
}

pub fn preview(state: &AppState, plan: OperationPlan) -> AppResult<OperationPreview> {
    state.operations.preview(plan)
}

/// Drop a preview the user dismissed without confirming.
///
/// Succeeds whether or not the preview was still held: the caller is a dialog
/// close handler, and "it was already gone" is the same outcome it asked for.
pub fn discard_preview(state: &AppState, operation_id: &OperationId) -> AppResult<()> {
    state.operations.discard(operation_id);
    Ok(())
}

pub fn execute(state: &AppState, operation_id: &OperationId) -> AppResult<OperationRecord> {
    state.operations.execute(operation_id)
}

pub fn cancel(state: &AppState, operation_id: &OperationId) -> AppResult<()> {
    state.operations.cancel(operation_id)
}

pub fn list(state: &AppState, limit: Option<u32>) -> AppResult<Vec<OperationRecord>> {
    state
        .operations
        .list(limit.unwrap_or(DEFAULT_JOURNAL_LIMIT))
}

pub fn get(state: &AppState, operation_id: &OperationId) -> AppResult<OperationRecord> {
    state.operations.get(operation_id)
}

pub fn items(
    state: &AppState,
    operation_id: &OperationId,
    page: PageRequest,
) -> AppResult<Page<CatalogOperationItem>> {
    state.operations.items(operation_id, page)
}

pub fn delete(state: &AppState, operation_id: &OperationId) -> AppResult<()> {
    state.operations.delete(operation_id)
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
            AppError::internal("OPERATION_TASK_FAILED", "File operation did not complete")
                .with_details(e.to_string())
        })?
}

#[tauri::command]
pub async fn get_operation_capabilities(
    state: State<'_, AppState>,
    for_path: Option<String>,
) -> AppResult<OperationCapabilities> {
    blocking(&state, move |s| capabilities(s, for_path.as_deref())).await
}

#[tauri::command]
pub async fn preview_operation(
    state: State<'_, AppState>,
    plan: OperationPlan,
) -> AppResult<OperationPreview> {
    blocking(&state, move |s| preview(s, plan)).await
}

#[tauri::command]
pub async fn discard_operation_preview(
    state: State<'_, AppState>,
    operation_id: OperationId,
) -> AppResult<()> {
    blocking(&state, move |s| discard_preview(s, &operation_id)).await
}

#[tauri::command]
pub async fn execute_operation(
    state: State<'_, AppState>,
    operation_id: OperationId,
) -> AppResult<OperationRecord> {
    blocking(&state, move |s| execute(s, &operation_id)).await
}

#[tauri::command]
pub async fn cancel_operation(
    state: State<'_, AppState>,
    operation_id: OperationId,
) -> AppResult<()> {
    blocking(&state, move |s| cancel(s, &operation_id)).await
}

#[tauri::command]
pub async fn list_operations(
    state: State<'_, AppState>,
    limit: Option<u32>,
) -> AppResult<Vec<OperationRecord>> {
    blocking(&state, move |s| list(s, limit)).await
}

#[tauri::command]
pub async fn get_operation(
    state: State<'_, AppState>,
    operation_id: OperationId,
) -> AppResult<OperationRecord> {
    blocking(&state, move |s| get(s, &operation_id)).await
}

#[tauri::command]
pub async fn get_operation_items(
    state: State<'_, AppState>,
    operation_id: OperationId,
    page: PageRequest,
) -> AppResult<Page<CatalogOperationItem>> {
    blocking(&state, move |s| items(s, &operation_id, page)).await
}

#[tauri::command]
pub async fn delete_operation(
    state: State<'_, AppState>,
    operation_id: OperationId,
) -> AppResult<()> {
    blocking(&state, move |s| delete(s, &operation_id)).await
}
