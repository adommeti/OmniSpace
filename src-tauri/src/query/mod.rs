//! Query service: the sole normal read path for both UI and AI
//! (ARCHITECTURE.md §9). All paging, sorting, filtering and aggregation run
//! inside SQLite; no result set is ever fully loaded to be post-processed.

mod sqlite;

use serde::{Deserialize, Serialize};

use crate::domain::{
    AgeBucket, DirectoryStats, ExtensionStat, FileRecord, HardLinkStats, NodeId, ObjectType,
    OwnerStat, ScanId,
};
use crate::error::AppResult;

pub use sqlite::{ScanDbLocator, SqliteQueryService};

/// Hard ceiling on rows returned by any single query call.
pub const MAX_PAGE_SIZE: u32 = 1_000;
/// Hard ceiling on how far a caller may page into a result set.
///
/// `offset` was the one caller-controlled value the query layer passed to
/// SQLite unbounded, and offset paging makes the engine produce and discard
/// every skipped row. The cost is bounded by the table rather than by the
/// number asked for, but it is not free: on the 2M-row fixture `OFFSET
/// 1_000_000_000` walked the whole size index for nothing (0.0 ms -> 22.6 ms)
/// and turned a filtered search page into a full pass (180 ms -> 270 ms).
///
/// 1,000,000 rows is far past any reachable UI page (a grid pages 1,000 at a
/// time) while still refusing to walk an arbitrary distance. The AI tool layer
/// clamps itself to a much tighter `MAX_TOOL_OFFSET`.
pub const MAX_PAGE_OFFSET: u64 = 1_000_000;
/// Hard ceiling on breakdown rows (extensions, owners, largest files).
pub const MAX_BREAKDOWN_LIMIT: u32 = 500;
/// Default modification-age thresholds in days (PRD FR-500).
pub const DEFAULT_AGE_THRESHOLDS_DAYS: [u32; 4] = [30, 90, 365, 730];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SortDirection {
    Asc,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum NodeSortKey {
    Name,
    /// Directories sort by their rolled-up size once aggregates exist.
    LogicalSize,
    AllocatedSize,
    ModifiedAt,
    CreatedAt,
    Extension,
    Path,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SortSpec {
    pub key: NodeSortKey,
    pub direction: SortDirection,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: NodeSortKey::LogicalSize,
            direction: SortDirection::Desc,
        }
    }
}

/// Offset paging request; clamped to `MAX_PAGE_SIZE` at the boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRequest {
    pub offset: u64,
    pub limit: u32,
}

impl PageRequest {
    pub fn clamped(self) -> Self {
        Self {
            offset: self.offset.min(MAX_PAGE_OFFSET),
            limit: self.limit.clamp(1, MAX_PAGE_SIZE),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page<T> {
    pub items: Vec<T>,
    pub offset: u64,
    /// Total matching rows when cheaply known.
    pub total: Option<u64>,
    /// True while the underlying scan is still running (partial data).
    pub partial: bool,
}

/// A node as returned by listings and search: the stored record plus the
/// derived extension and, for directories, the materialised rollup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeEntry {
    pub node: FileRecord,
    /// Lower-case extension without the dot; `None` for none / directories.
    pub extension: Option<String>,
    /// Present for directories once the scan finalized its aggregates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<DirectoryStats>,
    /// Errors attached to this node (rolled up for directories with stats).
    pub error_count: u64,
}

/// Rollup for a scope (whole scan or a subtree).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeSummary {
    pub scan_id: ScanId,
    pub node_id: Option<NodeId>,
    pub file_count: u64,
    pub folder_count: u64,
    pub logical_bytes: u64,
    /// Sum of known allocated sizes only.
    pub allocated_bytes_known: u64,
    /// Number of files whose allocated size is unavailable.
    pub allocated_unknown_count: u64,
    pub error_count: u64,
    pub newest_modified_at: Option<i64>,
    /// Entry-vs-physical accounting for hard links inside the scope. Zeros
    /// while the scan is still partial (computed from the finalized index).
    pub hard_links: HardLinkStats,
    pub partial: bool,
}

/// AND-composed filter (PRD FR-600). Every field is optional; empty vectors
/// mean "no restriction".
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeFilter {
    /// Restrict to descendants of this directory.
    pub scope: Option<NodeId>,
    pub path_contains: Option<String>,
    pub path_starts_with: Option<String>,
    pub name_contains: Option<String>,
    /// Lower-case extensions without dot; `""` selects files without one.
    pub extensions: Vec<String>,
    /// Empty = files, directories and reparse points alike.
    pub object_types: Vec<ObjectType>,
    pub min_logical_size: Option<u64>,
    pub max_logical_size: Option<u64>,
    pub min_allocated_size: Option<u64>,
    pub max_allocated_size: Option<u64>,
    /// Unix milliseconds, inclusive.
    pub modified_after: Option<i64>,
    /// Unix milliseconds, exclusive.
    pub modified_before: Option<i64>,
    pub created_after: Option<i64>,
    pub created_before: Option<i64>,
    pub owner_sids: Vec<String>,
    /// `Some(true)` = only nodes with scan errors; `Some(false)` = only without.
    pub has_errors: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    pub filter: NodeFilter,
    pub sort: SortSpec,
    pub page: PageRequest,
    /// Also compute matched count and capacity totals (one extra aggregate pass).
    #[serde(default)]
    pub include_totals: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub page: Page<NodeEntry>,
    /// Present when `include_totals` was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totals: Option<SearchTotals>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchTotals {
    pub matched: u64,
    pub logical_bytes: u64,
    pub allocated_bytes_known: u64,
    pub allocated_unknown_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgeBreakdownRequest {
    pub scope: Option<NodeId>,
    /// Ascending bucket boundaries in days; defaults to `DEFAULT_AGE_THRESHOLDS_DAYS`.
    #[serde(default)]
    pub thresholds_days: Vec<u32>,
    /// Reference time (unix ms) supplied by the caller for determinism.
    pub now: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgeBreakdown {
    pub buckets: Vec<AgeBucket>,
    /// Files without a modification timestamp.
    pub unknown_file_count: u64,
    pub unknown_logical_bytes: u64,
    pub partial: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerBreakdownRequest {
    pub scope: Option<NodeId>,
    /// Files modified before `now - stale_after_days` count as stale.
    pub stale_after_days: u32,
    pub now: i64,
    pub limit: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Breakdown<T> {
    pub items: Vec<T>,
    pub partial: bool,
}

/// One row of `scan_errors`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanErrorEntry {
    pub error_id: i64,
    pub node_id: Option<NodeId>,
    pub path: String,
    pub phase: String,
    pub os_code: Option<i32>,
    pub message: String,
}

/// Read-only query contract consumed by Tauri commands and the AI tool
/// registry. Implemented over per-scan SQLite databases.
pub trait QueryService: Send + Sync {
    fn scope_summary(&self, scan_id: &ScanId, node_id: Option<NodeId>) -> AppResult<ScopeSummary>;

    fn list_children(
        &self,
        scan_id: &ScanId,
        parent_id: Option<NodeId>,
        sort: SortSpec,
        page: PageRequest,
    ) -> AppResult<Page<NodeEntry>>;

    fn largest_files(
        &self,
        scan_id: &ScanId,
        scope: Option<NodeId>,
        limit: u32,
    ) -> AppResult<Breakdown<NodeEntry>>;

    fn search_nodes(&self, scan_id: &ScanId, request: &SearchRequest) -> AppResult<SearchResult>;

    fn extension_breakdown(
        &self,
        scan_id: &ScanId,
        scope: Option<NodeId>,
        limit: u32,
    ) -> AppResult<Breakdown<ExtensionStat>>;

    fn age_breakdown(
        &self,
        scan_id: &ScanId,
        request: &AgeBreakdownRequest,
    ) -> AppResult<AgeBreakdown>;

    fn owner_breakdown(
        &self,
        scan_id: &ScanId,
        request: &OwnerBreakdownRequest,
    ) -> AppResult<Breakdown<OwnerStat>>;

    fn scan_errors(&self, scan_id: &ScanId, page: PageRequest) -> AppResult<Page<ScanErrorEntry>>;

    /// Root-to-node chain for `node_id` (the node itself last). Bounded by the
    /// tree depth (`MAX_ANCESTRY_DEPTH`); used for breadcrumbs and route
    /// restoration without loading any sibling rows.
    fn node_ancestry(&self, scan_id: &ScanId, node_id: NodeId) -> AppResult<Vec<NodeEntry>>;
}

/// Hard cap on the number of rows `node_ancestry` returns (Windows paths are
/// bounded by MAX_PATH-per-component rules well below this).
pub const MAX_ANCESTRY_DEPTH: u32 = 512;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_request_is_clamped() {
        let p = PageRequest {
            offset: 10,
            limit: 0,
        }
        .clamped();
        assert_eq!(p.limit, 1);
        let p = PageRequest {
            offset: 0,
            limit: 1_000_000,
        }
        .clamped();
        assert_eq!(p.limit, MAX_PAGE_SIZE);
    }

    #[test]
    fn filter_defaults_are_unrestricted() {
        let f: NodeFilter = serde_json::from_str("{}").unwrap_or_default();
        assert_eq!(f, NodeFilter::default());
    }
}
