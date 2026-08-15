//! Manual file operations (ARCHITECTURE.md §16). Never reachable from the AI
//! module. Interface only in Phase 00.
//!
//! Flow: selection -> preview -> validation -> confirmation -> execute ->
//! journal -> mark scan stale. Permanent delete is never a fallback for a
//! failed Recycle/Quarantine.

use serde::{Deserialize, Serialize};

use crate::domain::{NodeId, OperationId, ScanId};
use crate::error::AppResult;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationKind {
    Copy {
        destination: String,
    },
    Move {
        destination: String,
    },
    Rename {
        new_name: String,
    },
    /// Create a ZIP; never removes originals.
    ArchiveZip {
        destination: String,
    },
    Recycle,
    Quarantine {
        quarantine_root: String,
    },
    PermanentDelete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationItem {
    pub scan_id: ScanId,
    pub node_id: NodeId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationPlan {
    pub kind: OperationKind,
    pub items: Vec<OperationItem>,
}

/// Executes previewed, confirmed plans. Revalidates every target before mutation.
pub trait FileOperationService: Send + Sync {
    fn preview(&self, plan: &OperationPlan) -> AppResult<OperationId>;
    fn execute(&self, operation_id: &OperationId) -> AppResult<()>;
}
