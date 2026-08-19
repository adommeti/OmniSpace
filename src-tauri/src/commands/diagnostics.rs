//! `diagnostics` command family: `export_diagnostics`.
//!
//! The screen itself needs no command of its own -- it is built from
//! `get_app_info` and `get_scan_diagnostics`, which already exist. This module
//! adds only the export, and follows `import_export::export_scan` exactly: an
//! `async` command, a native "save" dialog called **from Rust**, and
//! `Ok(None)` when the user dismisses it (a normal outcome, not an error).
//! The webview never supplies a filesystem destination -- `capabilities`
//! grants no `dialog:*` or `fs:*` permission (ADR-012 decision 7).

use std::path::PathBuf;

use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::app_state::AppState;
use crate::diagnostics::export::{
    build_bundle, default_file_name, write_bundle, BundleSources, DiagnosticScanError,
    DiagnosticScanErrors, ExportDiagnosticsRequest, MAX_ERRORS_PER_SCAN, MAX_SCANS_IN_BUNDLE,
};
use crate::diagnostics::scan_diagnostics;
use crate::error::{AppError, AppResult};
use crate::import_export::api::ExportOutcome;
use crate::query::{PageRequest, QueryService};
use crate::scan::time::now_ms;

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

/// Gather everything the bundle is made of.
///
/// A scan whose per-scan database has been deleted or is locked must not fail
/// the whole export: the group is recorded with the error *code* and no rows,
/// so the bundle says "these could not be read" instead of silently pretending
/// the scan had no errors.
pub fn collect_sources(state: &AppState, now: i64) -> AppResult<BundleSources> {
    let scans = state.scans.list_summaries()?;
    let mut scan_errors = Vec::new();

    for summary in scans.into_iter().take(MAX_SCANS_IN_BUNDLE) {
        let page = PageRequest {
            offset: 0,
            limit: MAX_ERRORS_PER_SCAN,
        };
        let group = match state.query.scan_errors(&summary.scan_id, page) {
            Ok(page) => {
                let returned = page.items.len();
                let returned_u64 = u64::try_from(returned).unwrap_or(u64::MAX);
                let truncated = page.total.is_some_and(|total| total > returned_u64);
                DiagnosticScanErrors {
                    scan_id: summary.scan_id.as_str().to_string(),
                    display_name: summary.display_name.clone(),
                    total: page.total,
                    returned,
                    truncated,
                    unavailable: None,
                    entries: page
                        .items
                        .into_iter()
                        .map(DiagnosticScanError::from)
                        .collect(),
                }
            }
            Err(err) => DiagnosticScanErrors {
                scan_id: summary.scan_id.as_str().to_string(),
                display_name: summary.display_name.clone(),
                total: None,
                returned: 0,
                truncated: false,
                unavailable: Some(err.code),
                entries: Vec::new(),
            },
        };
        scan_errors.push(group);
    }

    Ok(BundleSources {
        scan_engine: scan_diagnostics(&state.scans, now),
        scan_errors,
    })
}

/// Assemble, redact and write. Split out from the command so the whole export
/// is exercised in tests without a Tauri runtime or a dialog.
pub fn export_to(
    state: &AppState,
    request: &ExportDiagnosticsRequest,
    destination: PathBuf,
    now: i64,
) -> AppResult<ExportOutcome> {
    let sources = collect_sources(state, now)?;
    let bundle = build_bundle(sources, request, now)?;
    write_bundle(&bundle, &destination)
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
                "DIAGNOSTICS_TASK_FAILED",
                "Diagnostics export did not complete",
            )
            .with_details(e.to_string())
        })?
}

fn destination_from_picked(picked: tauri_plugin_dialog::FilePath) -> AppResult<PathBuf> {
    picked.into_path().map_err(|e| {
        AppError::validation(
            "EXPORT_DESTINATION_INVALID",
            "Could not use the selected destination",
        )
        .with_details(e.to_string())
    })
}

/// Write a diagnostics bundle to a file the user picks.
///
/// `request.includePaths` defaults to `false`; the UI states which mode it is
/// about to use before the dialog opens. An `async` command runs on the async
/// runtime rather than the UI thread, so calling `blocking_save_file()`
/// directly here is correct (see the note on `import_export::export_scan`).
#[tauri::command]
pub async fn export_diagnostics<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: ExportDiagnosticsRequest,
) -> AppResult<Option<ExportOutcome>> {
    let now = now_ms();
    let picked = app
        .dialog()
        .file()
        .add_filter("OmniSpace diagnostics", &["json"])
        .set_file_name(default_file_name(now))
        .blocking_save_file();
    let Some(picked) = picked else {
        return Ok(None);
    };
    let destination = destination_from_picked(picked)?;

    blocking(&state, move |s| {
        export_to(s, &request, destination, now).map(Some)
    })
    .await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const NOW_MS: i64 = 1_786_797_296_789;

    fn state(tmp: &tempfile::TempDir) -> AppState {
        AppState::new(tmp.path().join("OmniSpace")).unwrap()
    }

    #[test]
    fn an_empty_installation_still_produces_a_valid_bundle() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(&tmp);
        let dest = tmp.path().join("bundle.json");
        let outcome = export_to(
            &state,
            &ExportDiagnosticsRequest::default(),
            dest.clone(),
            NOW_MS,
        )
        .unwrap();
        assert_eq!(outcome.path, dest.to_string_lossy());
        assert!(outcome.bytes > 0);
        let parsed: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&dest).unwrap()).unwrap();
        assert_eq!(parsed["redaction"]["pathsIncluded"], false);
        assert!(parsed["scanErrors"].is_array());
    }
}
