//! Manual file operations (ARCHITECTURE.md §16, PRD FR-900).
//!
//! Never reachable from the AI module: `ai` does not receive this service and
//! no tool in it names one of these types (SECURITY_AND_PRIVACY.md §4).
//!
//! Flow: selection -> preview -> validation -> confirmation -> execute ->
//! journal -> mark scan stale. Permanent delete is a separate, explicit choice
//! and is never a fallback for a failed recycle or quarantine.
//!
//! Layout:
//!
//! * `plan`       — typed plans, item resolution, preview (all platforms);
//! * `validate`   — revalidation immediately before mutation (all platforms);
//! * `identity`   — stable file identity where the platform has one, and the
//!   revalidation strength report for the preview;
//! * `fsops`      — the `FileMutator` seam and the `std::fs` backend;
//! * `archive`    — ZIP creation;
//! * `quarantine` — the SMB quarantine layout;
//! * `recycle`    — where a Recycle Bin can exist (all platforms, though the
//!   drive-type lookup itself is Windows-only);
//! * `windows`    — `IFileOperation` backend, Windows only;
//! * `service`    — the manager that ties them together;
//! * `api`        — DTOs and the event seam.

pub mod api;
pub mod archive;
pub mod fsops;
pub mod identity;
pub mod plan;
pub mod quarantine;
pub mod recycle;
pub mod service;
pub mod validate;
#[cfg(windows)]
pub mod windows;

use std::sync::Arc;

pub use api::{
    CollectingOperationEvents, NoopOperationEvents, OperationCapabilities, OperationEvent,
    OperationEventKind, OperationEventSink, OperationItemRecord, OperationRecord,
    PreviewOperationRequest,
};
pub use fsops::{FileMutator, StdMutator};
pub use identity::{revalidation_strength, Revalidation};
pub use plan::{
    GroupKey, OperationItemRef, OperationPlan, OperationPreview, PlanGroup, PreviewItem,
    Recoverability, MAX_GROUP_REFS_PER_OPERATION, MAX_ITEMS_PER_OPERATION,
};
pub use service::{OperationManager, MAX_ACTIVE_OPERATIONS};

/// The Windows Shell backend where it exists, `std::fs` everywhere else.
///
/// `IFileOperation` is what gives copy/move/rename their Explorer semantics
/// and is the only public way to reach the Recycle Bin; off Windows there is
/// nothing to reach, so recycle is refused rather than emulated.
pub fn default_mutator() -> Arc<dyn FileMutator> {
    #[cfg(windows)]
    {
        Arc::new(windows::ShellMutator)
    }
    #[cfg(not(windows))]
    {
        Arc::new(StdMutator)
    }
}

#[cfg(test)]
pub(crate) mod tests_support {
    use crate::db::CatalogOperation;
    use crate::domain::{
        CollisionPolicy, OperationId, OperationKind, OperationProgress, OperationState,
    };

    /// A journal row with no interesting content, for tests that only care
    /// about the shape around it.
    pub fn sample_record() -> CatalogOperation {
        CatalogOperation {
            operation_id: OperationId::new("op-1"),
            kind: OperationKind::Recycle,
            state: OperationState::Ready,
            collision_policy: CollisionPolicy::Skip,
            started_at: 0,
            completed_at: None,
            source_summary: String::new(),
            destination: None,
            initiated_by: "test".into(),
            progress: OperationProgress::default(),
            scan_ids: Vec::new(),
            failure: None,
        }
    }
}
