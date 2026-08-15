//! Post-enumeration enrichment (owner SID lookup, SID→name resolution).
//! Runs asynchronously after records are committed (ARCHITECTURE.md §12).

use crate::domain::NodeId;
use crate::error::AppResult;

/// Resolves a SID string to a display name, caching per unique SID.
pub trait SidResolver: Send + Sync {
    fn resolve(&self, sid: &str) -> AppResult<Option<String>>;
}

/// Produces owner SIDs for committed nodes in bounded batches.
pub trait OwnerEnricher: Send + Sync {
    fn owner_sid(&self, node_id: NodeId, path: &str) -> AppResult<Option<String>>;
}
