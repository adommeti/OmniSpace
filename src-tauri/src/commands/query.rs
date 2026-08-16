//! Read-only query commands over the per-scan databases.
//!
//! Each `#[tauri::command]` is a thin wrapper around a plain function taking
//! `&AppState`, so the logic is unit-testable without a Tauri runtime. Every
//! entry point validates `scan_id` before touching the query service.

use tauri::State;

use crate::app_state::AppState;
use crate::db::paths::validate_scan_id;
use crate::domain::{ExtensionStat, NodeId, OwnerStat, ScanId};
use crate::error::AppResult;
use crate::query::{
    AgeBreakdown, AgeBreakdownRequest, Breakdown, NodeEntry, OwnerBreakdownRequest, Page,
    PageRequest, QueryService, ScanErrorEntry, ScopeSummary, SearchRequest, SearchResult, SortSpec,
};

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

fn service(state: &AppState) -> &dyn QueryService {
    state.query.as_ref()
}

pub fn scope_summary(
    state: &AppState,
    scan_id: &ScanId,
    node_id: Option<NodeId>,
) -> AppResult<ScopeSummary> {
    validate_scan_id(scan_id)?;
    service(state).scope_summary(scan_id, node_id)
}

pub fn children(
    state: &AppState,
    scan_id: &ScanId,
    parent_id: Option<NodeId>,
    sort: SortSpec,
    page: PageRequest,
) -> AppResult<Page<NodeEntry>> {
    validate_scan_id(scan_id)?;
    service(state).list_children(scan_id, parent_id, sort, page)
}

pub fn largest_files(
    state: &AppState,
    scan_id: &ScanId,
    scope: Option<NodeId>,
    limit: u32,
) -> AppResult<Breakdown<NodeEntry>> {
    validate_scan_id(scan_id)?;
    service(state).largest_files(scan_id, scope, limit)
}

pub fn search(
    state: &AppState,
    scan_id: &ScanId,
    request: &SearchRequest,
) -> AppResult<SearchResult> {
    validate_scan_id(scan_id)?;
    service(state).search_nodes(scan_id, request)
}

pub fn extension_breakdown(
    state: &AppState,
    scan_id: &ScanId,
    scope: Option<NodeId>,
    limit: u32,
) -> AppResult<Breakdown<ExtensionStat>> {
    validate_scan_id(scan_id)?;
    service(state).extension_breakdown(scan_id, scope, limit)
}

pub fn age_breakdown(
    state: &AppState,
    scan_id: &ScanId,
    request: &AgeBreakdownRequest,
) -> AppResult<AgeBreakdown> {
    validate_scan_id(scan_id)?;
    service(state).age_breakdown(scan_id, request)
}

pub fn owner_breakdown(
    state: &AppState,
    scan_id: &ScanId,
    request: &OwnerBreakdownRequest,
) -> AppResult<Breakdown<OwnerStat>> {
    validate_scan_id(scan_id)?;
    service(state).owner_breakdown(scan_id, request)
}

pub fn scan_errors(
    state: &AppState,
    scan_id: &ScanId,
    page: PageRequest,
) -> AppResult<Page<ScanErrorEntry>> {
    validate_scan_id(scan_id)?;
    service(state).scan_errors(scan_id, page)
}

pub fn node_ancestry(
    state: &AppState,
    scan_id: &ScanId,
    node_id: NodeId,
) -> AppResult<Vec<NodeEntry>> {
    validate_scan_id(scan_id)?;
    service(state).node_ancestry(scan_id, node_id)
}

// ---------------------------------------------------------------------------
// Tauri command wrappers (names mirrored in `src/lib/tauri/invoke.ts`)
//
// A synchronous `#[tauri::command]` runs on the invoking (main/UI) thread
// (tauri-macros `ExecutionContext::Blocking`), so a 300 ms aggregate on a
// 2M-row database would freeze the webview. Every wrapper is therefore
// `async` and hands the SQLite work to the blocking pool.
// ---------------------------------------------------------------------------

/// Run a query body on the blocking pool with a shared handle to the state's
/// query service. `AppState` itself stays behind `State`; only the `Arc` moves.
async fn blocking<T, F>(state: &State<'_, AppState>, f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&AppState) -> AppResult<T> + Send + 'static,
{
    let snapshot = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&snapshot))
        .await
        .map_err(|e| {
            crate::error::AppError::internal("QUERY_TASK_FAILED", "Query task did not complete")
                .with_details(e.to_string())
        })?
}

#[tauri::command]
pub async fn get_scope_summary(
    state: State<'_, AppState>,
    scan_id: ScanId,
    node_id: Option<NodeId>,
) -> AppResult<ScopeSummary> {
    blocking(&state, move |s| scope_summary(s, &scan_id, node_id)).await
}

#[tauri::command]
pub async fn list_children(
    state: State<'_, AppState>,
    scan_id: ScanId,
    parent_id: Option<NodeId>,
    sort: SortSpec,
    page: PageRequest,
) -> AppResult<Page<NodeEntry>> {
    blocking(&state, move |s| {
        children(s, &scan_id, parent_id, sort, page)
    })
    .await
}

#[tauri::command]
pub async fn get_largest_files(
    state: State<'_, AppState>,
    scan_id: ScanId,
    scope: Option<NodeId>,
    limit: u32,
) -> AppResult<Breakdown<NodeEntry>> {
    blocking(&state, move |s| largest_files(s, &scan_id, scope, limit)).await
}

#[tauri::command]
pub async fn search_nodes(
    state: State<'_, AppState>,
    scan_id: ScanId,
    request: SearchRequest,
) -> AppResult<SearchResult> {
    blocking(&state, move |s| search(s, &scan_id, &request)).await
}

#[tauri::command]
pub async fn get_extension_breakdown(
    state: State<'_, AppState>,
    scan_id: ScanId,
    scope: Option<NodeId>,
    limit: u32,
) -> AppResult<Breakdown<ExtensionStat>> {
    blocking(&state, move |s| {
        extension_breakdown(s, &scan_id, scope, limit)
    })
    .await
}

#[tauri::command]
pub async fn get_age_breakdown(
    state: State<'_, AppState>,
    scan_id: ScanId,
    request: AgeBreakdownRequest,
) -> AppResult<AgeBreakdown> {
    blocking(&state, move |s| age_breakdown(s, &scan_id, &request)).await
}

#[tauri::command]
pub async fn get_owner_breakdown(
    state: State<'_, AppState>,
    scan_id: ScanId,
    request: OwnerBreakdownRequest,
) -> AppResult<Breakdown<OwnerStat>> {
    blocking(&state, move |s| owner_breakdown(s, &scan_id, &request)).await
}

#[tauri::command]
pub async fn get_scan_errors(
    state: State<'_, AppState>,
    scan_id: ScanId,
    page: PageRequest,
) -> AppResult<Page<ScanErrorEntry>> {
    blocking(&state, move |s| scan_errors(s, &scan_id, page)).await
}

#[tauri::command]
pub async fn get_node_ancestry(
    state: State<'_, AppState>,
    scan_id: ScanId,
    node_id: NodeId,
) -> AppResult<Vec<NodeEntry>> {
    blocking(&state, move |s| node_ancestry(s, &scan_id, node_id)).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::db::{NewScan, ScanDb, ScanWriter};
    use crate::domain::{CancellationToken, ScanProfile, ScanState, TargetKind};
    use crate::fixtures::{generate, FixtureManifest, FixtureSpec};
    use crate::query::{NodeFilter, MAX_PAGE_SIZE};

    fn state_with_scan(id: &str) -> (tempfile::TempDir, AppState, FixtureManifest) {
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
        let manifest = generate(&spec, &mut writer, 97, &CancellationToken::new()).unwrap();
        writer
            .finalize(ScanState::CompletedWithErrors, 2_000)
            .unwrap();
        (tmp, state, manifest)
    }

    #[test]
    fn scope_summary_matches_fixture_totals() {
        let (_tmp, state, manifest) = state_with_scan("scan-a");
        let summary = scope_summary(&state, &ScanId::new("scan-a"), None).unwrap();
        assert_eq!(summary.file_count, manifest.file_count);
        assert_eq!(summary.folder_count, manifest.folder_count);
        assert_eq!(summary.logical_bytes, manifest.logical_bytes);
        assert_eq!(summary.error_count, manifest.error_count);
        assert!(!summary.partial);
    }

    #[test]
    fn other_commands_run_against_fixture() {
        let (_tmp, state, manifest) = state_with_scan("scan-b");
        let id = ScanId::new("scan-b");
        let page = PageRequest {
            offset: 0,
            limit: 10,
        };

        let kids = children(&state, &id, None, SortSpec::default(), page).unwrap();
        assert!(!kids.items.is_empty());

        let big = largest_files(&state, &id, None, 5).unwrap();
        assert!(big.items.len() <= 5);

        let found = search(
            &state,
            &id,
            &SearchRequest {
                filter: NodeFilter::default(),
                sort: SortSpec::default(),
                page,
                include_totals: true,
            },
        )
        .unwrap();
        assert_eq!(found.page.items.len(), 10);
        assert!(found.totals.is_some());

        let ext = extension_breakdown(&state, &id, None, 10).unwrap();
        assert!(!ext.items.is_empty());

        let age = age_breakdown(
            &state,
            &id,
            &AgeBreakdownRequest {
                scope: None,
                thresholds_days: vec![],
                now: FixtureSpec::tiny(7).now,
            },
        )
        .unwrap();
        assert!(!age.buckets.is_empty());

        let owners = owner_breakdown(
            &state,
            &id,
            &OwnerBreakdownRequest {
                scope: None,
                stale_after_days: 90,
                now: FixtureSpec::tiny(7).now,
                limit: 10,
            },
        )
        .unwrap();
        assert!(!owners.partial);

        let errors = scan_errors(
            &state,
            &id,
            PageRequest {
                offset: 0,
                limit: MAX_PAGE_SIZE,
            },
        )
        .unwrap();
        assert_eq!(errors.items.len() as u64, manifest.error_count);
    }

    #[test]
    fn invalid_scan_id_is_rejected_before_db_access() {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        let bad = ScanId::new("../x");
        let page = PageRequest {
            offset: 0,
            limit: 1,
        };
        let codes = [
            scope_summary(&state, &bad, None).unwrap_err().code,
            children(&state, &bad, None, SortSpec::default(), page)
                .unwrap_err()
                .code,
            largest_files(&state, &bad, None, 1).unwrap_err().code,
            extension_breakdown(&state, &bad, None, 1).unwrap_err().code,
            scan_errors(&state, &bad, page).unwrap_err().code,
        ];
        assert!(codes.iter().all(|c| c == "INVALID_SCAN_ID"), "{codes:?}");
    }

    #[test]
    fn missing_scan_reports_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        let err = scope_summary(&state, &ScanId::new("nope"), None).unwrap_err();
        assert_eq!(err.code, "SCAN_DB_NOT_FOUND");
    }
}
