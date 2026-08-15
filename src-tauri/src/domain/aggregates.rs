//! Aggregate and metadata records shared by the DB writer, the query service
//! and (later) the AI tool registry. Plain data; no SQLite/Tauri dependency.

use serde::{Deserialize, Serialize};

use super::{NodeId, ScanId, ScanProfile, ScanState, TargetKind};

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
    /// True once `directory_stats` has been materialised for the whole tree.
    pub aggregates_ready: bool,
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
    pub file_count: u64,
    pub logical_bytes: u64,
    pub allocated_bytes_known: u64,
    pub allocated_unknown_count: u64,
    /// Bytes in files older than the requested staleness threshold.
    pub stale_logical_bytes: u64,
    pub stale_file_count: u64,
}
