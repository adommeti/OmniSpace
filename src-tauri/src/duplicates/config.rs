//! Duplicate-run configuration: what the user asked for, and the resource
//! bounds the engine is allowed to use (PRD FR-802/FR-803/FR-804, FR-1300).
//!
//! Hash workers are configured separately from scan workers on purpose: hashing
//! reads file *contents*, so a share that copes with metadata enumeration can
//! still be saturated by a handful of readers (PRD PR-5).

use serde::{Deserialize, Serialize};

use crate::domain::{NodeId, PerformancePreset, ScanId};
use crate::error::{AppError, AppResult};

/// Catalog settings key for the user's hash-resource overrides.
pub const DUPLICATE_RESOURCES_SETTING_KEY: &str = "duplicates.resources";

/// Identifies the content-hash contract a stored run was produced under. Bump
/// when the fingerprint sampling or the hash changes so old runs stay readable
/// but are never silently compared against new ones.
pub const HASH_ALGORITHM: &str = "sha256";
pub const HASH_ALGORITHM_VERSION: i64 = 1;

pub const MAX_SCOPES_PER_RUN: usize = 32;
/// Match `PERFORMANCE_LIMITS` in `src/lib/tauri/dto/settings.ts`: the Settings
/// screen already offers these two budgets, so the clamps must agree.
pub const LOCAL_HASH_WORKER_LIMIT: usize = 16;
pub const NETWORK_HASH_WORKER_LIMIT: usize = 8;
pub const READ_BUFFER_RANGE: (usize, usize) = (16 * 1024, 8 * 1024 * 1024);
pub const FINGERPRINT_BLOCK_RANGE: (usize, usize) = (4 * 1024, 1024 * 1024);

/// Two scopes on one scan where one contains the other. Shared by
/// `DuplicateRunConfig::validated` (whole scan vs. folder, decided here) and
/// `DuplicateManager::resolve_scopes` (folder vs. ancestor folder, which
/// needs the scan database).
pub(crate) fn overlapping_scopes() -> AppError {
    AppError::validation(
        "OVERLAPPING_DUPLICATE_SCOPES",
        "Two selected scopes overlap; a folder cannot be analysed together with the scan or folder that contains it",
    )
}

/// One scan (optionally narrowed to a subtree) taking part in a run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateScope {
    pub scan_id: ScanId,
    /// `None` means the whole scan.
    #[serde(default)]
    pub node_id: Option<NodeId>,
}

/// What the user asked this run to do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateRunConfig {
    pub scopes: Vec<DuplicateScope>,
    /// Files smaller than this are never candidates. Zero-byte files are always
    /// excluded: every empty file matches every other one and the group carries
    /// no recoverable bytes.
    pub min_size_bytes: u64,
    /// Stage B. Sampling head/tail blocks is worth a second open only when a
    /// size class is large or crowded; see [`DuplicateRunConfig::fingerprint_worthwhile`].
    pub fingerprint: bool,
    /// Stage D: re-read confirmed members and compare byte for byte.
    pub verify_bytes: bool,
    /// Coarse worker preset applied to the configured hash-worker budgets.
    pub performance_preset: PerformancePreset,
}

impl Default for DuplicateRunConfig {
    fn default() -> Self {
        Self {
            scopes: Vec::new(),
            min_size_bytes: 1,
            fingerprint: true,
            verify_bytes: false,
            performance_preset: PerformancePreset::Balanced,
        }
    }
}

impl DuplicateRunConfig {
    /// Reject a run that could never produce a meaningful result before any
    /// file is opened.
    pub fn validated(self) -> AppResult<Self> {
        if self.scopes.is_empty() {
            return Err(AppError::validation(
                "NO_DUPLICATE_SCOPES",
                "Select at least one scan or folder to analyse",
            ));
        }
        if self.scopes.len() > MAX_SCOPES_PER_RUN {
            return Err(AppError::validation(
                "TOO_MANY_DUPLICATE_SCOPES",
                format!("At most {MAX_SCOPES_PER_RUN} scopes per run"),
            ));
        }
        let mut seen: Vec<(ScanId, Option<NodeId>)> = Vec::with_capacity(self.scopes.len());
        for scope in &self.scopes {
            crate::db::paths::validate_scan_id(&scope.scan_id)?;
            let key = (scope.scan_id.clone(), scope.node_id);
            if seen.contains(&key) {
                return Err(AppError::validation(
                    "DUPLICATE_SCOPE_REPEATED",
                    "The same scope was selected twice",
                ));
            }
            // A folder cannot be analysed together with the whole scan that
            // contains it. Folder-vs-ancestor-folder overlap needs the scan
            // database and is decided by `DuplicateManager::resolve_scopes`.
            if seen.iter().any(|(scan, node)| {
                *scan == scope.scan_id && (node.is_none() || scope.node_id.is_none())
            }) {
                return Err(overlapping_scopes());
            }
            seen.push(key);
        }
        Ok(Self {
            // A zero-byte candidate can never yield recoverable bytes.
            min_size_bytes: self.min_size_bytes.max(1),
            ..self
        })
    }

    /// Stage B only pays for itself when a size class is crowded or its members
    /// are big enough that a full read would dominate. Two small files are
    /// cheaper to hash outright than to open twice.
    pub fn fingerprint_worthwhile(&self, size: u64, members: u64, block: usize) -> bool {
        self.fingerprint && size > (block as u64) * 2 && (members > 2 || size >= 4 * 1024 * 1024)
    }
}

/// Bounds the engine may not exceed, whatever the run asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DuplicateResourceConfig {
    /// Concurrent readers for scopes on local volumes/folders.
    pub local_hash_workers: usize,
    /// Concurrent readers for UNC/mapped scopes. Deliberately far lower.
    pub network_hash_workers: usize,
    /// Read buffer per worker; also the memory bound of the hashing stage.
    pub read_buffer_bytes: usize,
    /// Bytes sampled from the head and from the tail during stage B.
    pub fingerprint_block_bytes: usize,
    /// Candidate rows written per transaction.
    pub batch_size: usize,
    /// Minimum spacing between two progress events for one run.
    pub progress_interval_ms: u64,
}

impl Default for DuplicateResourceConfig {
    fn default() -> Self {
        Self {
            local_hash_workers: 4,
            network_hash_workers: 2,
            read_buffer_bytes: 1024 * 1024,
            fingerprint_block_bytes: 64 * 1024,
            batch_size: 1_000,
            progress_interval_ms: 250,
        }
    }
}

impl DuplicateResourceConfig {
    /// Clamp every field into its supported range. Never fails: a corrupt or
    /// hostile settings row is pulled to the nearest safe value.
    pub fn validated(self) -> Self {
        Self {
            local_hash_workers: self.local_hash_workers.clamp(1, LOCAL_HASH_WORKER_LIMIT),
            network_hash_workers: self
                .network_hash_workers
                .clamp(1, NETWORK_HASH_WORKER_LIMIT),
            read_buffer_bytes: self
                .read_buffer_bytes
                .clamp(READ_BUFFER_RANGE.0, READ_BUFFER_RANGE.1),
            fingerprint_block_bytes: self
                .fingerprint_block_bytes
                .clamp(FINGERPRINT_BLOCK_RANGE.0, FINGERPRINT_BLOCK_RANGE.1),
            batch_size: self.batch_size.clamp(100, 10_000),
            progress_interval_ms: self.progress_interval_ms.clamp(50, 5_000),
        }
    }

    /// Workers for a run. A run touching any network scope is throttled to the
    /// network budget: one slow share must not be hammered because the other
    /// scope happened to be a local disk.
    pub fn workers_for(&self, preset: PerformancePreset, any_network: bool) -> usize {
        let cap = if any_network {
            self.network_hash_workers.min(self.local_hash_workers)
        } else {
            self.local_hash_workers
        };
        match preset {
            PerformancePreset::Low => 1,
            PerformancePreset::Balanced => cap.div_ceil(2).max(1),
            PerformancePreset::Maximum => cap.max(1),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn scope(scan: &str) -> DuplicateScope {
        DuplicateScope {
            scan_id: ScanId::new(scan),
            node_id: None,
        }
    }

    fn sub(scan: &str, id: i64) -> DuplicateScope {
        DuplicateScope {
            scan_id: ScanId::new(scan),
            node_id: Some(NodeId(id)),
        }
    }

    #[test]
    fn rejects_empty_repeated_and_invalid_scopes() {
        let base = DuplicateRunConfig::default();
        assert_eq!(
            base.clone().validated().unwrap_err().code,
            "NO_DUPLICATE_SCOPES"
        );
        let repeated = DuplicateRunConfig {
            scopes: vec![scope("a"), scope("a")],
            ..base.clone()
        };
        assert_eq!(
            repeated.validated().unwrap_err().code,
            "DUPLICATE_SCOPE_REPEATED"
        );
        let hostile = DuplicateRunConfig {
            scopes: vec![scope("../etc")],
            ..base.clone()
        };
        assert_eq!(hostile.validated().unwrap_err().code, "INVALID_SCAN_ID");
        let too_many = DuplicateRunConfig {
            scopes: (0..MAX_SCOPES_PER_RUN + 1)
                .map(|i| scope(&format!("s{i}")))
                .collect(),
            ..base
        };
        assert_eq!(
            too_many.validated().unwrap_err().code,
            "TOO_MANY_DUPLICATE_SCOPES"
        );
    }

    #[test]
    fn a_folder_inside_a_whole_scan_scope_is_refused_as_overlapping() {
        let base = DuplicateRunConfig::default();
        let whole_then_sub = DuplicateRunConfig {
            scopes: vec![scope("a"), sub("a", 5)],
            ..base.clone()
        };
        assert_eq!(
            whole_then_sub.validated().unwrap_err().code,
            "OVERLAPPING_DUPLICATE_SCOPES"
        );
        let sub_then_whole = DuplicateRunConfig {
            scopes: vec![sub("a", 5), scope("a")],
            ..base.clone()
        };
        assert_eq!(
            sub_then_whole.validated().unwrap_err().code,
            "OVERLAPPING_DUPLICATE_SCOPES"
        );
        // Two folders on the same scan: ancestry is the engine's call, not
        // config validation's.
        let two_subs = DuplicateRunConfig {
            scopes: vec![sub("a", 5), sub("a", 6)],
            ..base.clone()
        };
        assert!(two_subs.validated().is_ok());
        // Different scans never overlap.
        let different_scans = DuplicateRunConfig {
            scopes: vec![scope("a"), sub("b", 5)],
            ..base.clone()
        };
        assert!(different_scans.validated().is_ok());
        // An exact repeat of the whole scan is still reported as repeated,
        // not overlapping.
        let repeated = DuplicateRunConfig {
            scopes: vec![scope("a"), scope("a")],
            ..base
        };
        assert_eq!(
            repeated.validated().unwrap_err().code,
            "DUPLICATE_SCOPE_REPEATED"
        );
    }

    #[test]
    fn zero_byte_files_are_never_candidates() {
        let cfg = DuplicateRunConfig {
            scopes: vec![scope("a")],
            min_size_bytes: 0,
            ..DuplicateRunConfig::default()
        }
        .validated()
        .unwrap();
        assert_eq!(cfg.min_size_bytes, 1);
    }

    #[test]
    fn fingerprint_is_skipped_for_small_uncrowded_groups() {
        let cfg = DuplicateRunConfig {
            scopes: vec![scope("a")],
            ..DuplicateRunConfig::default()
        };
        let block = 64 * 1024;
        // Two small files: a full hash costs less than two opens each.
        assert!(!cfg.fingerprint_worthwhile(200 * 1024, 2, block));
        // Crowded size class.
        assert!(cfg.fingerprint_worthwhile(200 * 1024, 3, block));
        // Big files, even as a pair.
        assert!(cfg.fingerprint_worthwhile(8 * 1024 * 1024, 2, block));
        // Smaller than the samples themselves: nothing to save.
        assert!(!cfg.fingerprint_worthwhile(1_000, 9, block));
        let off = DuplicateRunConfig {
            fingerprint: false,
            ..cfg
        };
        assert!(!off.fingerprint_worthwhile(8 * 1024 * 1024, 9, block));
    }

    #[test]
    fn hostile_resource_values_are_clamped() {
        let cfg = DuplicateResourceConfig {
            local_hash_workers: 10_000,
            network_hash_workers: 10_000,
            read_buffer_bytes: usize::MAX,
            fingerprint_block_bytes: 0,
            batch_size: 0,
            progress_interval_ms: 0,
        }
        .validated();
        assert_eq!(cfg.local_hash_workers, LOCAL_HASH_WORKER_LIMIT);
        assert_eq!(cfg.network_hash_workers, NETWORK_HASH_WORKER_LIMIT);
        assert_eq!(cfg.read_buffer_bytes, READ_BUFFER_RANGE.1);
        assert_eq!(cfg.fingerprint_block_bytes, FINGERPRINT_BLOCK_RANGE.0);
        assert_eq!(cfg.batch_size, 100);
        assert_eq!(cfg.progress_interval_ms, 50);
    }

    #[test]
    fn network_scopes_pull_the_whole_run_down_to_the_network_budget() {
        let cfg = DuplicateResourceConfig {
            local_hash_workers: 8,
            network_hash_workers: 2,
            ..DuplicateResourceConfig::default()
        }
        .validated();
        assert_eq!(cfg.workers_for(PerformancePreset::Maximum, false), 8);
        assert_eq!(cfg.workers_for(PerformancePreset::Balanced, false), 4);
        assert_eq!(cfg.workers_for(PerformancePreset::Low, false), 1);
        assert_eq!(cfg.workers_for(PerformancePreset::Maximum, true), 2);
        assert_eq!(cfg.workers_for(PerformancePreset::Balanced, true), 1);
    }
}
