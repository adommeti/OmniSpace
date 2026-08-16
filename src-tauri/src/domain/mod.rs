//! Core domain types shared by every service (ARCHITECTURE.md §4).
//!
//! This module has no dependency on Tauri, SQLite, or Windows APIs.

mod aggregates;
mod duplicates;
mod ids;
mod operations;
mod records;
mod scan;

pub use aggregates::{
    AgeBucket, DirectoryStats, EnrichmentState, ExtensionStat, HardLinkStats, OwnerStat,
    ScanMetadata,
};
pub use duplicates::{DuplicateFailureKind, DuplicatePhase, DuplicateProgress, DuplicateRunState};
pub use ids::{DuplicateRunId, NodeId, OperationId, ScanId};
pub use operations::{
    CollisionPolicy, ItemIssue, ItemOutcome, OperationKind, OperationProgress, OperationState,
};
pub use records::{FileRecord, ObjectType, ScanErrorRecord};
pub use scan::{
    CancellationToken, PerformancePreset, ReparsePolicy, ScanControl, ScanOptions, ScanPhase,
    ScanProfile, ScanProgress, ScanSource, ScanState, ScanTarget, TargetKind,
};
