//! Duplicate detection (ARCHITECTURE.md §15). Reads file contents locally and
//! only after the user explicitly starts a run. Interface only in Phase 00.

use serde::{Deserialize, Serialize};

use crate::domain::{CancellationToken, DuplicateRunId, NodeId, ScanId};
use crate::error::AppResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateScope {
    pub scan_id: ScanId,
    pub node_id: Option<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateRunConfig {
    pub scopes: Vec<DuplicateScope>,
    /// Files smaller than this are ignored as candidates.
    pub min_size_bytes: u64,
    /// Phase D byte-for-byte verification.
    pub verify_bytes: bool,
    /// Concurrency for hashing; defaults low for network targets.
    pub hash_concurrency: usize,
}

impl Default for DuplicateRunConfig {
    fn default() -> Self {
        Self {
            scopes: Vec::new(),
            min_size_bytes: 1,
            verify_bytes: false,
            hash_concurrency: 2,
        }
    }
}

/// Staged engine: size candidates → fingerprint → full hash → optional verify.
pub trait DuplicateEngine: Send + Sync {
    fn start(
        &self,
        config: DuplicateRunConfig,
        cancellation: CancellationToken,
    ) -> AppResult<DuplicateRunId>;
}
