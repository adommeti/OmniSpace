//! `operations` command family: preview, execute, cancel and read the journal.
//! Thin wrappers over [`crate::operations::OperationManager`].
//!
//! There is no command that mutates a path directly. Every mutation goes
//! through a plan that was previewed under an id the UI has to hand back, so
//! nothing can be executed that was not described to the user first.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::app_state::AppState;
use crate::commands::settings::{AppSettings, ShareQuarantine};
use crate::db::{CatalogOperationItem, ScanDb};
use crate::domain::{OperationId, ScanId};
use crate::error::{AppError, AppResult};
use crate::operations::api::OperationCapabilities;
use crate::operations::quarantine::{share_of, suggested_root};
use crate::operations::{OperationItemRef, OperationPlan, OperationPreview, OperationRecord};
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
// Quarantine roots per share (spec §2)
// ---------------------------------------------------------------------------

/// One quarantine prompt row: the items on one share (or one local drive) and
/// the root they would go to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineRootEntry {
    /// `\\server\share` (lowercase), or `None` for a local or mapped drive.
    pub share: Option<String>,
    pub root: String,
    /// `true` when no Settings entry covers this share and `root` is
    /// `quarantine::suggested_root`; the prompt tags such rows.
    pub suggested: bool,
    pub items: Vec<OperationItemRef>,
}

/// Group `(item, display path)` pairs by share, or by suggested root for a
/// local drive, in first-seen order. A share with a Settings entry gets that
/// root; every other group gets the suggestion, marked as such.
pub fn resolve_roots(
    paths: Vec<(OperationItemRef, String)>,
    shares: &[ShareQuarantine],
) -> Vec<QuarantineRootEntry> {
    let mut out: Vec<(String, QuarantineRootEntry)> = Vec::new();
    for (item, path) in paths {
        let share = share_of(&path);
        let suggestion = suggested_root(&path);
        let key = share.clone().unwrap_or_else(|| suggestion.clone());
        if let Some((_, entry)) = out.iter_mut().find(|(k, _)| *k == key) {
            entry.items.push(item);
            continue;
        }
        let configured = share
            .as_deref()
            .and_then(|s| shares.iter().find(|e| e.share == s))
            .map(|e| e.root.clone());
        let entry = QuarantineRootEntry {
            share,
            suggested: configured.is_none(),
            root: configured.unwrap_or(suggestion),
            items: vec![item],
        };
        out.push((key, entry));
    }
    out.into_iter().map(|(_, entry)| entry).collect()
}

/// `display_path` of each item, read from the scan database that indexed it.
/// Same refuse-rather-than-drop stance as `resolve_items` (unknown scan
/// surfaces as `SCAN_DB_NOT_FOUND`, unknown node as `NODE_NOT_FOUND`).
fn display_paths(
    state: &AppState,
    items: Vec<OperationItemRef>,
) -> AppResult<Vec<(OperationItemRef, String)>> {
    let mut by_scan: Vec<(ScanId, Vec<OperationItemRef>)> = Vec::new();
    for item in items {
        match by_scan.iter_mut().find(|(id, _)| *id == item.scan_id) {
            Some((_, list)) => list.push(item),
            None => by_scan.push((item.scan_id.clone(), vec![item])),
        }
    }
    let mut out = Vec::new();
    for (scan_id, list) in by_scan {
        let db = ScanDb::open_read_only(state.dirs.scan_db(&scan_id)?)?;
        let mut stmt = db
            .connection()
            .prepare("SELECT display_path FROM nodes WHERE id = ?1")?;
        for item in list {
            let mut rows = stmt.query([item.node_id.0])?;
            let row = rows.next()?.ok_or_else(|| {
                AppError::validation("NODE_NOT_FOUND", "That item is not in this scan")
                    .with_details(item.node_id.to_string())
            })?;
            let display_path: String = row.get(0)?;
            out.push((item, display_path));
        }
    }
    Ok(out)
}

pub fn quarantine_roots(
    state: &AppState,
    items: Vec<OperationItemRef>,
) -> AppResult<Vec<QuarantineRootEntry>> {
    let shares = crate::commands::settings::get(state)?.smb_quarantine.shares;
    let paths = display_paths(state, items)?;
    Ok(resolve_roots(paths, &shares))
}

// ---------------------------------------------------------------------------
// Destination picker (spec §3; the command lands here so the Settings cards
// can use it, the operations prompt gains it in PR 2)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DestinationPickKind {
    /// Native folder picker.
    Folder,
    /// Native save dialog for a `.zip`.
    Archive,
}

/// Where the dialog opens: the current field value if it is an existing
/// directory, else the configured default if it is one, else `None` (the OS
/// default). Pure apart from the `is_dir` probe, so it is unit-tested with
/// temp directories. An unreachable UNC path here delays the dialog by the
/// SMB timeout; the value is only handed to the dialog, never read or written.
pub fn start_dir(current: Option<&str>, configured: Option<&str>) -> Option<PathBuf> {
    [current, configured]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new)
        .find(|p| p.is_dir())
        .map(Path::to_path_buf)
}

fn configured_default(kind: DestinationPickKind, settings: &AppSettings) -> Option<&str> {
    match kind {
        DestinationPickKind::Folder => settings.operations.copy_move_destination.as_deref(),
        DestinationPickKind::Archive => settings.operations.archive_folder.as_deref(),
    }
}

/// Splits an archive `start_in` into its folder and file-name halves. The
/// frontend sends `<folder>\<selection>.zip` so the save dialog can open in
/// the folder with the name filled in; this returns `None` unless the tail
/// is a `.zip` name, and `dir` is `None` when there is no separator (a bare
/// file name with no folder). Split manually on `\` or `/` rather than
/// `Path::file_name`/`Path::parent`: on macOS `\` is not a path separator,
/// so those would treat a Windows-style `start_in` as one unsplit name.
fn split_archive_start_in(start_in: &str) -> Option<(Option<&str>, &str)> {
    let is_zip_name = |name: &str| {
        name.rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("zip"))
    };

    match start_in.rsplit_once(['\\', '/']) {
        None => is_zip_name(start_in).then_some((None, start_in)),
        Some((head, name)) => {
            if !is_zip_name(name) {
                return None;
            }
            // A bare root has no meaningful head: `/r.zip` splits to
            // `("", "r.zip")` and `C:\r.zip` splits to `("C:", "r.zip")` --
            // an empty string or a drive letter alone isn't a directory the
            // dialog can open, so keep the separator (`/`, `C:\`) in `dir`
            // rather than dropping it.
            let dir = if head.is_empty() || head.ends_with(':') {
                &start_in[..=head.len()]
            } else {
                head
            };
            Some((Some(dir), name))
        }
    }
}

fn picked_to_string(picked: tauri_plugin_dialog::FilePath) -> AppResult<String> {
    let path = picked.into_path().map_err(|e| {
        AppError::validation(
            "PICK_DESTINATION_INVALID",
            "Could not use the selected destination",
        )
        .with_details(e.to_string())
    })?;
    Ok(path.to_string_lossy().into_owned())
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

/// Which quarantine root each share in the selection would use (spec §2).
/// Read-only: nothing is planned or previewed here.
#[tauri::command]
pub async fn resolve_quarantine_roots(
    state: State<'_, AppState>,
    items: Vec<OperationItemRef>,
) -> AppResult<Vec<QuarantineRootEntry>> {
    blocking(&state, move |s| quarantine_roots(s, items)).await
}

/// Native destination picker. `Ok(None)` means the user dismissed the dialog
/// -- a normal outcome, not an error. An `async` command runs on the async
/// runtime, not the UI thread, so the blocking dialog call is correct here
/// (see the note on `import_export::export_scan`).
#[tauri::command]
pub async fn pick_destination<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    kind: DestinationPickKind,
    start_in: Option<String>,
) -> AppResult<Option<String>> {
    // Split into an owned `(dir, name)` up front so the borrow of `start_in`
    // taken by `split_archive_start_in` is dropped before `start_in` itself
    // is moved into the fallback arm below.
    let archive_split: Option<(Option<String>, String)> = match kind {
        DestinationPickKind::Archive => start_in
            .as_deref()
            .and_then(split_archive_start_in)
            .map(|(dir, name)| (dir.map(str::to_string), name.to_string())),
        DestinationPickKind::Folder => None,
    };
    let (folder_start_in, file_name) = match archive_split {
        Some((dir, name)) => (dir, Some(name)),
        None => (start_in, None),
    };

    let directory = blocking(&state, move |s| {
        let settings = crate::commands::settings::get(s)?;
        Ok(start_dir(
            folder_start_in.as_deref(),
            configured_default(kind, &settings),
        ))
    })
    .await?;

    let mut dialog = app.dialog().file();
    if let Some(dir) = directory {
        dialog = dialog.set_directory(dir);
    }
    let picked = match kind {
        DestinationPickKind::Folder => dialog.blocking_pick_folder(),
        DestinationPickKind::Archive => dialog
            .add_filter("ZIP archive", &["zip"])
            // Only reached if the frontend sends no `.zip` name; kept aligned
            // with the frontend's own fallback (`DEFAULT_ARCHIVE_NAME` in
            // `src/features/operations/destination.ts`).
            .set_file_name(file_name.as_deref().unwrap_or("selection.zip"))
            .blocking_save_file(),
    };
    let Some(picked) = picked else {
        return Ok(None);
    };
    picked_to_string(picked).map(Some)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::commands::settings::ShareQuarantine;
    use crate::db::{NewScan, ScanDb, ScanWriter};
    use crate::domain::{NodeId, ScanControl, ScanId, ScanProfile, ScanState, TargetKind};
    use crate::fixtures::{generate, FixtureSpec};

    fn share(share: &str, root: &str) -> ShareQuarantine {
        ShareQuarantine {
            share: share.to_string(),
            root: root.to_string(),
        }
    }

    fn item(scan: &str, node: i64) -> OperationItemRef {
        OperationItemRef {
            scan_id: ScanId::new(scan),
            node_id: NodeId(node),
        }
    }

    #[test]
    fn a_configured_share_returns_its_root_and_the_rest_are_suggested() {
        let paths = vec![
            (item("s1", 1), "\\\\FS01\\Eng\\projects\\a.txt".to_string()),
            (item("s1", 2), "\\\\fs01\\eng\\projects\\b.txt".to_string()),
            (item("s2", 3), "\\\\fs02\\home$\\u\\c.txt".to_string()),
            (item("s3", 4), "C:\\data\\d.txt".to_string()),
            (item("s3", 5), "C:\\other\\e.txt".to_string()),
        ];
        let shares = vec![share("\\\\fs01\\eng", "\\\\fs01\\eng\\q")];
        let roots = resolve_roots(paths, &shares);
        assert_eq!(roots.len(), 3);

        assert_eq!(roots[0].share.as_deref(), Some("\\\\fs01\\eng"));
        assert_eq!(roots[0].root, "\\\\fs01\\eng\\q");
        assert!(!roots[0].suggested);
        assert_eq!(roots[0].items, vec![item("s1", 1), item("s1", 2)]);

        assert_eq!(roots[1].share.as_deref(), Some("\\\\fs02\\home$"));
        assert_eq!(roots[1].root, "\\\\fs02\\home$\\.omnispace-quarantine");
        assert!(roots[1].suggested);
        assert_eq!(roots[1].items, vec![item("s2", 3)]);

        // A local drive has no share; it is grouped by its suggested root.
        assert_eq!(roots[2].share, None);
        assert_eq!(roots[2].root, "C:\\.omnispace-quarantine");
        assert!(roots[2].suggested);
        assert_eq!(roots[2].items, vec![item("s3", 4), item("s3", 5)]);
    }

    #[test]
    fn two_local_drives_are_two_rows() {
        let paths = vec![
            (item("s1", 1), "C:\\a.txt".to_string()),
            (item("s1", 2), "D:\\b.txt".to_string()),
        ];
        let roots = resolve_roots(paths, &[]);
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].root, "C:\\.omnispace-quarantine");
        assert_eq!(roots[1].root, "D:\\.omnispace-quarantine");
    }

    #[test]
    fn no_items_means_no_rows() {
        assert!(resolve_roots(Vec::new(), &[]).is_empty());
    }

    fn state_with_scan(id: &str) -> (tempfile::TempDir, AppState) {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        let spec = FixtureSpec::tiny(7);
        let scan_id = ScanId::new(id);
        let db = ScanDb::create(
            state.dirs.scan_db(&scan_id).unwrap(),
            &NewScan {
                scan_id: scan_id.clone(),
                root_display_path: spec.root_display_path.clone(),
                root_internal_path: format!("\\\\?\\{}", spec.root_display_path),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Admin,
                started_at: 1_000,
                filesystem_type: Some("NTFS".into()),
                volume_identity: None,
            },
        )
        .unwrap();
        let mut writer = ScanWriter::new(db).unwrap();
        generate(&spec, &mut writer, 97, &ScanControl::new()).unwrap();
        writer.finalize(ScanState::Completed, 2_000).unwrap();
        (tmp, state)
    }

    #[test]
    fn the_command_body_reads_display_paths_from_the_scan_db() {
        // FixtureSpec::tiny roots at D:\Data, so every node lands on drive D.
        let (_tmp, state) = state_with_scan("scan-q");
        let roots = quarantine_roots(&state, vec![item("scan-q", 1), item("scan-q", 2)]).unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].share, None);
        assert_eq!(roots[0].root, "D:\\.omnispace-quarantine");
        assert!(roots[0].suggested);
        assert_eq!(roots[0].items, vec![item("scan-q", 1), item("scan-q", 2)]);
    }

    #[test]
    fn an_unknown_node_is_refused_not_dropped() {
        let (_tmp, state) = state_with_scan("scan-q");
        let err = quarantine_roots(&state, vec![item("scan-q", 9_999_999)]).unwrap_err();
        assert_eq!(err.code, "NODE_NOT_FOUND");
    }

    #[test]
    fn an_unknown_scan_is_refused() {
        let (_tmp, state) = state_with_scan("scan-q");
        let err = quarantine_roots(&state, vec![item("scan-missing", 1)]).unwrap_err();
        assert_eq!(err.code, "SCAN_DB_NOT_FOUND");
    }

    #[test]
    fn start_dir_prefers_the_current_value_when_it_is_a_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let current = tmp.path().join("current");
        let configured = tmp.path().join("configured");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir_all(&configured).unwrap();
        assert_eq!(
            start_dir(current.to_str(), configured.to_str()),
            Some(current.clone())
        );
    }

    #[test]
    fn start_dir_falls_back_to_the_configured_default_then_to_none() {
        let tmp = tempfile::tempdir().unwrap();
        let configured = tmp.path().join("configured");
        std::fs::create_dir_all(&configured).unwrap();
        let missing = tmp.path().join("missing");

        assert_eq!(
            start_dir(missing.to_str(), configured.to_str()),
            Some(configured.clone())
        );
        assert_eq!(
            start_dir(None, configured.to_str()),
            Some(configured.clone())
        );
        assert_eq!(start_dir(missing.to_str(), missing.to_str()), None);
        assert_eq!(start_dir(None, None), None);
        assert_eq!(start_dir(Some(""), Some("  ")), None);
    }

    #[test]
    fn a_file_is_not_a_start_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("archive.zip");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(start_dir(file.to_str(), None), None);
    }

    #[test]
    fn start_dir_trims_whitespace_around_an_existing_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        std::fs::create_dir_all(&dir).unwrap();
        let padded = format!("  {}  ", dir.to_str().unwrap());
        assert_eq!(start_dir(Some(&padded), None), Some(dir));
    }

    #[test]
    fn the_settings_default_for_a_kind_is_the_matching_folder() {
        let mut settings = crate::commands::settings::AppSettings::default();
        settings.operations.archive_folder = Some("D:\\Archives".to_string());
        settings.operations.copy_move_destination = Some("D:\\Out".to_string());
        assert_eq!(
            configured_default(DestinationPickKind::Folder, &settings),
            Some("D:\\Out")
        );
        assert_eq!(
            configured_default(DestinationPickKind::Archive, &settings),
            Some("D:\\Archives")
        );
    }

    #[test]
    fn pick_kind_deserialises_from_the_ts_names() {
        assert_eq!(
            serde_json::from_str::<DestinationPickKind>("\"folder\"").unwrap(),
            DestinationPickKind::Folder
        );
        assert_eq!(
            serde_json::from_str::<DestinationPickKind>("\"archive\"").unwrap(),
            DestinationPickKind::Archive
        );
        assert!(serde_json::from_str::<DestinationPickKind>("\"file\"").is_err());
    }

    #[test]
    fn split_archive_start_in_separates_folder_and_zip_name() {
        assert_eq!(
            split_archive_start_in("D:\\out\\report.zip"),
            Some((Some("D:\\out"), "report.zip"))
        );
        assert_eq!(
            split_archive_start_in("/Users/me/out/report.zip"),
            Some((Some("/Users/me/out"), "report.zip"))
        );
        assert_eq!(
            split_archive_start_in("report.zip"),
            Some((None, "report.zip"))
        );
        assert_eq!(
            split_archive_start_in("REPORT.ZIP"),
            Some((None, "REPORT.ZIP"))
        );
        assert_eq!(split_archive_start_in("D:\\out"), None);
        assert_eq!(split_archive_start_in("D:\\out\\"), None);
        assert_eq!(split_archive_start_in("x.zipx"), None);
    }

    #[test]
    fn split_archive_start_in_keeps_the_separator_for_a_root() {
        assert_eq!(
            split_archive_start_in("C:\\r.zip"),
            Some((Some("C:\\"), "r.zip"))
        );
        assert_eq!(split_archive_start_in("/r.zip"), Some((Some("/"), "r.zip")));
    }
}
