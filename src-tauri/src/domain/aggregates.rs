//! Aggregate and metadata records shared by the DB writer, the query service
//! and (later) the AI tool registry. Plain data; no SQLite/Tauri dependency.

use serde::{Deserialize, Serialize};

use super::{NodeId, ScanId, ScanProfile, ScanState, TargetKind};

/// Progress of an optional post-enumeration enrichment pass (owner SIDs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum EnrichmentState {
    /// The profile did not ask for it.
    #[default]
    NotCollected,
    /// Started but stopped early (cancelled/failed); some rows carry values.
    Partial,
    /// Every node was visited (individual lookups may still have failed and
    /// are preserved as scan errors).
    Complete,
}

/// Hard-link accounting for a scope (PRD FR-304, ARCHITECTURE.md §14).
///
/// Every path entry stays a row and counts toward the *entry/logical*
/// totals. `extra_*` measures what a *physical* interpretation would remove:
/// for each stable identity seen more than once inside the scope, all
/// entries but the first. It is only computed from rows that carry a
/// reliable identity; `unresolved_entries` counts multi-link files whose
/// identity was unavailable and therefore could not be deduplicated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HardLinkStats {
    /// File entries reporting a link count above one.
    pub link_entries: u64,
    /// Multi-link entries without a usable identity (cannot be deduplicated).
    pub unresolved_entries: u64,
    /// Entries beyond the first per identity within the scope.
    pub extra_entries: u64,
    /// Logical bytes those extra entries repeat.
    pub extra_logical_bytes: u64,
    /// Known allocated bytes those extra entries repeat.
    pub extra_allocated_bytes: u64,
}

impl HardLinkStats {
    /// `true` when a physical (deduplicated) figure can be stated exactly.
    pub fn physical_is_exact(&self) -> bool {
        self.unresolved_entries == 0
    }
}

/// Row of the per-scan `scan_metadata` table (ARCHITECTURE.md §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanMetadata {
    pub scan_id: ScanId,
    pub root_display_path: String,
    pub root_internal_path: String,
    pub target_kind: TargetKind,
    pub profile: ScanProfile,
    /// Unix milliseconds.
    pub started_at: i64,
    /// Unix milliseconds; `None` while the scan is active.
    pub completed_at: Option<i64>,
    pub state: ScanState,
    pub filesystem_type: Option<String>,
    pub volume_identity: Option<String>,
    pub logical_bytes: u64,
    /// Sum of known allocated sizes only (never substitutes logical size).
    pub allocated_bytes: u64,
    pub file_count: u64,
    pub folder_count: u64,
    pub error_count: u64,
    /// Files whose allocated size is unavailable (`allocated_size IS NULL`).
    /// Zero means `allocated_bytes` is exact for the whole scan.
    pub allocated_unknown_count: u64,
    pub owner_state: EnrichmentState,
    pub hard_links: HardLinkStats,
    /// True once `directory_stats` has been materialised for the whole tree.
    pub aggregates_ready: bool,
    /// True once `nodes_fts` has been rebuilt from `nodes` (finalize at schema
    /// 3 or later). Until then substring search falls back to `LIKE`.
    pub fts_ready: bool,
}

impl ScanMetadata {
    /// A scan is partial while it can still gain rows.
    pub fn is_partial(&self) -> bool {
        !self.state.is_terminal()
    }
}

/// Recursive rollup for one directory (`directory_stats` row).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryStats {
    pub node_id: NodeId,
    pub file_count: u64,
    /// Sub-directories, recursive (excludes the directory itself).
    pub folder_count: u64,
    pub logical_bytes: u64,
    /// Sum of known allocated sizes only.
    pub allocated_bytes_known: u64,
    /// Files whose allocated size is unavailable.
    pub allocated_unknown_count: u64,
    /// Scan errors attached to this directory or any descendant.
    pub error_count: u64,
    /// Newest file modification time in the subtree (unix ms).
    pub newest_modified_at: Option<i64>,
}

/// One row of an extension breakdown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionStat {
    /// Lower-case extension without the dot; `None` for files without one.
    pub extension: Option<String>,
    pub file_count: u64,
    pub logical_bytes: u64,
    pub allocated_bytes_known: u64,
    pub allocated_unknown_count: u64,
}

/// One modification-age bucket (PRD FR-500).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgeBucket {
    /// Inclusive lower bound in days; `0` for the newest bucket.
    pub min_age_days: u32,
    /// Exclusive upper bound in days; `None` for the oldest bucket.
    pub max_age_days: Option<u32>,
    pub file_count: u64,
    pub logical_bytes: u64,
    pub allocated_bytes_known: u64,
    pub allocated_unknown_count: u64,
}

/// One row of an owner breakdown (PRD FR-404).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerStat {
    /// Raw SID string; `None` groups files whose owner was not collected.
    pub owner_sid: Option<String>,
    /// `DOMAIN\name` from the cached SID resolution; `None` when the SID
    /// could not be resolved (deleted account, unreachable domain) — the SID
    /// itself stays visible.
    pub owner_name: Option<String>,
    pub file_count: u64,
    pub logical_bytes: u64,
    pub allocated_bytes_known: u64,
    pub allocated_unknown_count: u64,
    /// Bytes in files older than the requested staleness threshold.
    pub stale_logical_bytes: u64,
    pub stale_file_count: u64,
}
