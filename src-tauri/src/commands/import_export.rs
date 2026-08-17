//! `import_export` command family: `.omniscan` package export/import and
//! CSV/XLSX report exports. Thin wrappers over
//! [`crate::import_export::ImportExportManager`].
//!
//! Every export/import command that needs a filesystem destination calls a
//! native dialog from Rust (ADR-012 decision 7): the webview never supplies
//! a path, only a scan/report description. `Ok(None)` means the user
//! dismissed the dialog -- a normal outcome, not an error.

use std::path::PathBuf;

use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::app_state::AppState;
use crate::db::paths::validate_scan_id;
use crate::domain::ScanId;
use crate::error::{AppError, AppResult};
use crate::import_export::api::{
    ExportOutcome, ExportReportRequest, ExportScanRequest, ImportOutcome, ReportDataset,
};

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

fn validate_export_scan_request(request: &ExportScanRequest) -> AppResult<()> {
    validate_scan_id(&request.scan_id)
}

fn validate_export_report_request(request: &ExportReportRequest) -> AppResult<()> {
    validate_scan_id(&request.scope.scan_id)
}

/// `None` means "open the native picker"; `Some` came from a drag-drop
/// affordance and is untrusted, so it is validated hard before anything
/// touches it: the path must exist, be a regular file, and end in
/// `.omniscan` (CLAUDE.md invariant 10).
fn resolve_import_source(source_path: Option<&str>) -> AppResult<Option<PathBuf>> {
    let Some(raw) = source_path else {
        return Ok(None);
    };
    let path = PathBuf::from(raw);
    if !path.is_file() {
        return Err(
            AppError::import("IMPORT_SOURCE_NOT_FOUND", "That file could not be found")
                .with_path(raw),
        );
    }
    let has_omniscan_extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("omniscan"));
    if !has_omniscan_extension {
        return Err(AppError::import(
            "IMPORT_SOURCE_WRONG_EXTENSION",
            "OmniSpace only imports .omniscan files",
        )
        .with_path(raw));
    }
    Ok(Some(path))
}

fn scan_display_name(state: &AppState, scan_id: &ScanId) -> AppResult<String> {
    let catalog = state
        .catalog
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let scan = catalog.get_scan(scan_id)?.ok_or_else(|| {
        AppError::validation("SCAN_NOT_FOUND", "No scan with this id is catalogued")
    })?;
    Ok(scan.display_name)
}

/// Replaces anything that is not alphanumeric/space/`-`/`_` with `_`, so a
/// scan's (untrusted) display name can never inject path separators or
/// control characters into a suggested filename.
fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "scan".to_string()
    } else {
        trimmed.to_string()
    }
}

fn default_package_filename(display_name: &str) -> String {
    format!("{}.omniscan", sanitize_filename(display_name))
}

fn dataset_tag(dataset: ReportDataset) -> &'static str {
    match dataset {
        ReportDataset::Files => "files",
        ReportDataset::Extensions => "extensions",
        ReportDataset::Ages => "ages",
        ReportDataset::Owners => "owners",
        ReportDataset::Errors => "errors",
    }
}

fn default_report_filename(display_name: &str, dataset: ReportDataset, ext: &str) -> String {
    format!(
        "{}-{}.{}",
        sanitize_filename(display_name),
        dataset_tag(dataset),
        ext
    )
}

// ---------------------------------------------------------------------------
// Tauri command wrappers (names mirrored in `src/lib/tauri/invoke.ts`)
// ---------------------------------------------------------------------------

/// Run a job body on the blocking pool with a shared handle to the state's
/// import/export manager. Never used for the dialog calls themselves -- see
/// the note on `export_scan` below.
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
                "IMPORT_EXPORT_TASK_FAILED",
                "Import/export task did not complete",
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

/// Full `.omniscan` snapshot of one scan. The destination is chosen by a
/// native "save" dialog called from Rust -- the webview only names the scan.
///
/// An `async` command runs on the async runtime, not the UI thread, so
/// calling `blocking_save_file()` directly here is correct; offloading it
/// through `blocking()`/`spawn_blocking` would just move the wait to another
/// thread for no benefit, and calling it from a sync command or from
/// `setup()` would deadlock.
#[tauri::command]
pub async fn export_scan<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: ExportScanRequest,
) -> AppResult<Option<ExportOutcome>> {
    validate_export_scan_request(&request)?;
    let lookup_scan_id = request.scan_id.clone();
    let display_name = blocking(&state, move |s| scan_display_name(s, &lookup_scan_id)).await?;
    let default_name = default_package_filename(&display_name);

    let picked = app
        .dialog()
        .file()
        .add_filter("OmniSpace scan package", &["omniscan"])
        .set_file_name(&default_name)
        .blocking_save_file();
    let Some(picked) = picked else {
        return Ok(None);
    };
    let destination = destination_from_picked(picked)?;

    blocking(&state, move |s| {
        s.import_export
            .export_package(request, destination)
            .map(Some)
    })
    .await
}

/// Import a `.omniscan` package. `source_path` is `Some` for drag-and-drop
/// (validated hard before use) and `None` to open a native "open" dialog.
#[tauri::command]
pub async fn import_scan<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    source_path: Option<String>,
) -> AppResult<Option<ImportOutcome>> {
    let source = match resolve_import_source(source_path.as_deref())? {
        Some(path) => path,
        None => {
            let picked = app
                .dialog()
                .file()
                .add_filter("OmniSpace scan package", &["omniscan"])
                .blocking_pick_file();
            let Some(picked) = picked else {
                return Ok(None);
            };
            destination_from_picked(picked)?
        }
    };

    blocking(&state, move |s| {
        s.import_export.import_package(source).map(Some)
    })
    .await
}

#[derive(Clone, Copy)]
enum ReportFileKind {
    Csv,
    Xlsx,
}

impl ReportFileKind {
    fn extension(self) -> &'static str {
        match self {
            ReportFileKind::Csv => "csv",
            ReportFileKind::Xlsx => "xlsx",
        }
    }

    fn filter_name(self) -> &'static str {
        match self {
            ReportFileKind::Csv => "CSV",
            ReportFileKind::Xlsx => "Excel workbook",
        }
    }
}

async fn export_report<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: ExportReportRequest,
    kind: ReportFileKind,
) -> AppResult<Option<ExportOutcome>> {
    validate_export_report_request(&request)?;
    let lookup_scan_id = request.scope.scan_id.clone();
    let dataset = request.scope.dataset;
    let display_name = blocking(&state, move |s| scan_display_name(s, &lookup_scan_id)).await?;
    let default_name = default_report_filename(&display_name, dataset, kind.extension());

    let picked = app
        .dialog()
        .file()
        .add_filter(kind.filter_name(), &[kind.extension()])
        .set_file_name(&default_name)
        .blocking_save_file();
    let Some(picked) = picked else {
        return Ok(None);
    };
    let destination = destination_from_picked(picked)?;

    blocking(&state, move |s| {
        let outcome = match kind {
            ReportFileKind::Csv => s.import_export.export_report_csv(request, destination),
            ReportFileKind::Xlsx => s.import_export.export_report_xlsx(request, destination),
        };
        outcome.map(Some)
    })
    .await
}

/// Current view as CSV. `None` means the save dialog was dismissed.
#[tauri::command]
pub async fn export_csv<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: ExportReportRequest,
) -> AppResult<Option<ExportOutcome>> {
    export_report(app, state, request, ReportFileKind::Csv).await
}

/// Current view as an XLSX analysis workbook. `None` means the save dialog
/// was dismissed.
#[tauri::command]
pub async fn export_xlsx<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    request: ExportReportRequest,
) -> AppResult<Option<ExportOutcome>> {
    export_report(app, state, request, ReportFileKind::Xlsx).await
}

#[tauri::command]
pub async fn cancel_import_export(state: State<'_, AppState>, job_id: String) -> AppResult<()> {
    blocking(&state, move |s| s.import_export.cancel(&job_id)).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::import_export::api::SizeMode;
    use crate::query::{NodeFilter, SortSpec};

    fn report_request(scan_id: ScanId) -> ExportReportRequest {
        ExportReportRequest {
            scope: crate::import_export::api::ReportScope {
                scan_id,
                dataset: ReportDataset::Files,
                filter: NodeFilter::default(),
                sort: SortSpec::default(),
                size_mode: SizeMode::Logical,
                scope_label: None,
                filter_labels: vec![],
                now_ms: 0,
                stale_after_days: 30,
            },
        }
    }

    #[test]
    fn an_invalid_scan_id_is_rejected_before_any_work() {
        let request = ExportScanRequest {
            scan_id: ScanId::new("../escape"),
            include_summary: true,
        };
        assert_eq!(
            validate_export_scan_request(&request).unwrap_err().code,
            "INVALID_SCAN_ID"
        );
    }

    #[test]
    fn an_invalid_scan_id_in_a_report_scope_is_rejected_before_any_work() {
        let request = report_request(ScanId::new("../escape"));
        assert_eq!(
            validate_export_report_request(&request).unwrap_err().code,
            "INVALID_SCAN_ID"
        );
    }

    #[test]
    fn no_source_path_means_open_the_picker() {
        assert_eq!(resolve_import_source(None).unwrap(), None);
    }

    #[test]
    fn a_dragged_in_path_without_the_omniscan_extension_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("not-a-package.zip");
        std::fs::write(&path, b"x").unwrap();
        let err = resolve_import_source(Some(path.to_str().unwrap())).unwrap_err();
        assert_eq!(err.code, "IMPORT_SOURCE_WRONG_EXTENSION");
    }

    #[test]
    fn a_dragged_in_path_that_does_not_exist_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("missing.omniscan");
        let err = resolve_import_source(Some(path.to_str().unwrap())).unwrap_err();
        assert_eq!(err.code, "IMPORT_SOURCE_NOT_FOUND");
    }

    #[test]
    fn a_dragged_in_directory_is_rejected_even_with_the_right_extension() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("looks-like-a-package.omniscan");
        std::fs::create_dir_all(&dir).unwrap();
        let err = resolve_import_source(Some(dir.to_str().unwrap())).unwrap_err();
        assert_eq!(err.code, "IMPORT_SOURCE_NOT_FOUND");
    }

    #[test]
    fn default_filenames_sanitise_untrusted_display_names() {
        assert_eq!(
            default_package_filename("Report Q1 / 2026\\notes"),
            "Report Q1 _ 2026_notes.omniscan"
        );
        assert_eq!(
            default_report_filename("", ReportDataset::Owners, "csv"),
            "scan-owners.csv"
        );
    }
}
