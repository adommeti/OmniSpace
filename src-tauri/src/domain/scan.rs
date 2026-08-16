use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TargetKind {
    LocalVolume,
    LocalFolder,
    UncPath,
    MappedDrive,
}

/// Scan depth/enrichment preset (PRD FR-205).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanProfile {
    /// Enumeration + basic size/timestamps.
    Quick,
    /// Quick + allocated size + reparse/file identity metadata.
    Standard,
    /// Standard + owner SID enrichment.
    Admin,
    /// Granular toggles chosen by the user.
    Custom,
}

/// How directory reparse points (junctions, symlinks, mount points) are
/// traversed (PRD FR-303). Default never follows potentially cyclic links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ReparsePolicy {
    /// Detect and record, never descend.
    #[default]
    Never,
    /// Descend into volume mount points only (same machine, cycle-checked).
    MountPointsOnly,
    /// Descend into all directory links; visited identities prevent cycles.
    Always,
}

/// Coarse worker-budget preset (PRD FR-1300).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum PerformancePreset {
    Low,
    #[default]
    Balanced,
    Maximum,
}

/// Where a catalogued scan came from (PRD FR-1000: imports are offline snapshots).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ScanSource {
    #[default]
    Local,
    Imported,
}

/// A location the user asked to scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanTarget {
    /// User-facing path (`D:\Data`, `\\server\share`).
    pub display_path: String,
    /// Long-path-safe internal representation used by the scanner.
    pub internal_path: String,
    pub target_kind: TargetKind,
    pub scan_profile: ScanProfile,
}

/// Behavioural knobs for a scan run. Bounded by the orchestrator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOptions {
    pub collect_owner: bool,
    pub collect_allocated_size: bool,
    pub collect_reparse_metadata: bool,
    pub collect_file_identity: bool,
    pub reparse_policy: ReparsePolicy,
    pub performance_preset: PerformancePreset,
    pub batch_size: usize,
    pub worker_budget: usize,
    pub exclusions: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            collect_owner: false,
            collect_allocated_size: true,
            collect_reparse_metadata: true,
            collect_file_identity: true,
            reparse_policy: ReparsePolicy::Never,
            performance_preset: PerformancePreset::Balanced,
            batch_size: 2_000,
            worker_budget: 4,
            exclusions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanPhase {
    Queued,
    Enumerating,
    Aggregating,
    Enriching,
    Finalizing,
}

/// Lifecycle state (PRD FR-202).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanState {
    Queued,
    Running,
    Cancelling,
    Cancelled,
    Completed,
    CompletedWithErrors,
    Failed,
    /// Filesystem changed by an operation since the scan finished.
    Stale,
}

impl ScanState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ScanState::Cancelled
                | ScanState::Completed
                | ScanState::CompletedWithErrors
                | ScanState::Failed
                | ScanState::Stale
        )
    }
}

/// Bounded progress payload emitted on `scan://progress/{scanId}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub phase: ScanPhase,
    pub files_seen: u64,
    pub folders_seen: u64,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub records_committed: u64,
    pub errors: u64,
    /// Nodes visited by the owner-enrichment pass (`Enriching` phase only).
    #[serde(default)]
    pub enriched_nodes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_path: Option<String>,
}

/// Cheap, cloneable cancellation flag checked at directory and batch boundaries.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_token_is_shared_between_clones() {
        let token = CancellationToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        token.cancel();
        assert!(clone.is_cancelled());
    }

    #[test]
    fn terminal_states() {
        assert!(ScanState::Completed.is_terminal());
        assert!(!ScanState::Running.is_terminal());
        assert!(!ScanState::Cancelling.is_terminal());
    }
}
