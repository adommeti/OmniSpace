//! Scan validation, scope resolution and the facts every answer must state.
//!
//! Tools take a `scopePath` string and resolve it here. The alternative — the
//! `NodeId` the query service actually wants — is a per-scan SQLite rowid: a
//! model has no way to know one, and a guessed integer does not fail, it
//! silently summarises a different directory (ADR-014 decision 3).

use serde_json::{json, Value};

use crate::db::paths::validate_scan_id;
use crate::domain::{NodeId, ObjectType, ScanId, ScanSource, ScanState};
use crate::error::{AppError, AppResult};
use crate::query::{NodeFilter, NodeSortKey, PageRequest, SearchRequest, SortDirection, SortSpec};
use crate::scan::ScanSummary;

use super::AiToolContext;

/// Candidates examined when resolving a scope path. Path-ascending order puts
/// an exact match ahead of its own descendants, so a small window is enough.
const SCOPE_CANDIDATES: u32 = 8;

/// A resolved scope: the node to query, and the path it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedScope {
    pub node_id: Option<NodeId>,
    pub display_path: String,
}

impl ResolvedScope {
    pub fn whole_scan(root: impl Into<String>) -> Self {
        Self {
            node_id: None,
            display_path: root.into(),
        }
    }
}

/// Look the scan up and refuse traversal-shaped ids before touching the disk.
pub fn require_scan(ctx: &AiToolContext, scan_id: &ScanId) -> AppResult<ScanSummary> {
    validate_scan_id(scan_id)?;
    ctx.scans.scan(scan_id)
}

fn normalize(path: &str) -> String {
    let trimmed = path.trim();
    let trimmed = trimmed.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        path.trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn same_path(a: &str, b: &str) -> bool {
    // Windows paths are case-insensitive, and these are Windows paths even when
    // the index is being read on another platform.
    a.len() == b.len() && a.to_lowercase() == b.to_lowercase()
}

/// Resolve an optional `scopePath` against a scan.
///
/// `None` means the whole scan. A path that matches no directory, or matches
/// only as a prefix of other directories, is an error naming what was found —
/// never a silent fallback to the nearest candidate or to the whole scan.
pub fn resolve_scope(
    ctx: &AiToolContext,
    scan: &ScanSummary,
    scope_path: Option<&str>,
) -> AppResult<ResolvedScope> {
    let Some(raw) = scope_path else {
        return Ok(ResolvedScope::whole_scan(scan.display_path.clone()));
    };
    let wanted = normalize(raw);
    if wanted.is_empty() || same_path(&wanted, &normalize(&scan.display_path)) {
        return Ok(ResolvedScope::whole_scan(scan.display_path.clone()));
    }

    let request = SearchRequest {
        filter: NodeFilter {
            path_starts_with: Some(wanted.clone()),
            object_types: vec![ObjectType::Directory],
            ..NodeFilter::default()
        },
        sort: SortSpec {
            key: NodeSortKey::Path,
            direction: SortDirection::Asc,
        },
        page: PageRequest {
            offset: 0,
            limit: SCOPE_CANDIDATES,
        },
        include_totals: false,
    };
    let found = ctx.query.search_nodes(&scan.scan_id, &request)?;

    if let Some(exact) = found
        .page
        .items
        .iter()
        .find(|entry| same_path(&entry.node.display_path, &wanted))
    {
        return Ok(ResolvedScope {
            node_id: Some(exact.node.node_id),
            display_path: exact.node.display_path.clone(),
        });
    }

    let mut error = AppError::validation(
        "AI_TOOL_SCOPE_NOT_FOUND",
        "That path does not name a directory in this scan.",
    )
    .with_path(wanted);
    let candidates: Vec<&str> = found
        .page
        .items
        .iter()
        .take(3)
        .map(|entry| entry.node.display_path.as_str())
        .collect();
    if !candidates.is_empty() {
        error = error.with_details(format!(
            "Directories starting with it: {}",
            candidates.join(", ")
        ));
    }
    Err(error)
}

/// True while the scan is still moving: its numbers will change.
pub fn is_partial(state: ScanState) -> bool {
    !state.is_terminal()
}

/// The grounding block FR-1106 requires every answer to be able to state:
/// where the scan looked, when, whether it finished, and whether it is a live
/// index or an imported offline snapshot (ADR-012).
pub fn scan_facts(scan: &ScanSummary) -> Value {
    json!({
        "scanId": scan.scan_id,
        "displayName": scan.display_name,
        "rootPath": scan.display_path,
        "state": scan.state,
        "startedAt": scan.started_at,
        "completedAt": scan.completed_at,
        "fileCount": scan.file_count,
        "folderCount": scan.folder_count,
        "errorCount": scan.error_count,
        "imported": scan.source == ScanSource::Imported,
        "incomplete": is_partial(scan.state),
        "supersededByFileOperation": scan.stale_at,
    })
}

/// Bytes are reported with the known/unknown split intact. Allocated size is
/// unavailable for some files, and a sum that quietly omits them is not a
/// total (ARCHITECTURE.md §13).
pub fn capacity(logical: u64, allocated_known: u64, allocated_unknown: u64) -> Value {
    json!({
        "logicalBytes": logical,
        "allocatedBytesKnown": allocated_known,
        "allocatedUnknownCount": allocated_unknown,
        "allocatedIsExact": allocated_unknown == 0,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ai::tools::testing;

    #[test]
    fn an_absent_scope_path_means_the_whole_scan() {
        let ctx = testing::context();
        let scan = require_scan(&ctx, &testing::scan_id()).unwrap();
        let resolved = resolve_scope(&ctx, &scan, None).unwrap();
        assert_eq!(resolved.node_id, None);
        assert_eq!(resolved.display_path, scan.display_path);
    }

    #[test]
    fn the_scan_root_resolves_to_the_whole_scan_not_a_lookup() {
        let ctx = testing::context();
        let scan = require_scan(&ctx, &testing::scan_id()).unwrap();
        let resolved = resolve_scope(&ctx, &scan, Some(&scan.display_path)).unwrap();
        assert_eq!(resolved.node_id, None);
        // Trailing separators are noise, not a different path.
        let padded = format!("{}\\", scan.display_path);
        assert_eq!(
            resolve_scope(&ctx, &scan, Some(&padded)).unwrap().node_id,
            None
        );
    }

    #[test]
    fn a_real_directory_resolves_to_its_node() {
        let ctx = testing::context();
        let scan = require_scan(&ctx, &testing::scan_id()).unwrap();
        let dir = testing::some_directory(&ctx, &scan.scan_id);
        let resolved = resolve_scope(&ctx, &scan, Some(&dir)).unwrap();
        assert!(resolved.node_id.is_some());
        assert!(same_path(&resolved.display_path, &dir));
    }

    #[test]
    fn a_path_that_is_only_a_prefix_is_an_error_naming_the_candidates() {
        let ctx = testing::context();
        let scan = require_scan(&ctx, &testing::scan_id()).unwrap();
        let dir = testing::some_directory(&ctx, &scan.scan_id);
        // Chop the last character: still a prefix of a real directory, but not
        // itself a directory. Resolving it to the near miss would summarise the
        // wrong folder without saying so.
        let truncated = &dir[..dir.len() - 1];
        let err = resolve_scope(&ctx, &scan, Some(truncated)).unwrap_err();
        assert_eq!(err.code, "AI_TOOL_SCOPE_NOT_FOUND");
        assert!(err.details.unwrap_or_default().contains(&dir));
    }

    #[test]
    fn a_path_outside_the_scan_is_an_error_not_an_empty_result() {
        let ctx = testing::context();
        let scan = require_scan(&ctx, &testing::scan_id()).unwrap();
        let err = resolve_scope(&ctx, &scan, Some("Z:\\nowhere\\at\\all")).unwrap_err();
        assert_eq!(err.code, "AI_TOOL_SCOPE_NOT_FOUND");
    }

    #[test]
    fn a_traversal_shaped_scan_id_is_refused_before_any_lookup() {
        let ctx = testing::context();
        let err = require_scan(&ctx, &ScanId::new("../escape")).unwrap_err();
        assert_eq!(err.code, "INVALID_SCAN_ID");
    }

    #[test]
    fn facts_carry_root_time_state_and_the_imported_flag() {
        let ctx = testing::context();
        let scan = require_scan(&ctx, &testing::scan_id()).unwrap();
        let facts = scan_facts(&scan);
        assert_eq!(facts["rootPath"], scan.display_path);
        assert!(facts["startedAt"].is_string());
        assert_eq!(facts["imported"], false);
        assert_eq!(facts["incomplete"], false);
    }

    #[test]
    fn capacity_reports_whether_the_allocated_total_is_exact() {
        assert_eq!(capacity(10, 8, 0)["allocatedIsExact"], true);
        assert_eq!(capacity(10, 8, 3)["allocatedIsExact"], false);
    }
}
