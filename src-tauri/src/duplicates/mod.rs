//! Duplicate detection (PRD FR-800, ARCHITECTURE.md §15).
//!
//! Staged and explicit: nothing here runs during a normal scan, and file
//! contents are read only on this machine, only after the user starts a run
//! (SECURITY_AND_PRIVACY.md). The engine reports evidence — confirmed groups,
//! recoverable bytes, and every candidate it could not read — and never
//! nominates a member for removal.
//!
//! * [`candidates`] — stage A, size grouping over the scan databases;
//! * [`hash`] — stages B–D, the only code here that opens files;
//! * [`store`] — the per-run results database;
//! * [`engine`] — run lifecycle, worker pool, progress and cancellation.

pub mod api;
pub mod candidates;
pub mod config;
pub mod engine;
pub mod hash;
pub mod store;

pub use api::{
    CollectingDuplicateEvents, DuplicateEvent, DuplicateEventKind, DuplicateEventSink,
    DuplicateFailureEntry, DuplicateFileEntry, DuplicateGroupEntry, DuplicateRunSummary,
    DuplicateSessionSnapshot, NoopDuplicateEvents, StartDuplicateRunRequest,
};
pub use config::{
    DuplicateResourceConfig, DuplicateRunConfig, DuplicateScope, DUPLICATE_RESOURCES_SETTING_KEY,
    HASH_ALGORITHM, HASH_ALGORITHM_VERSION,
};
pub use engine::{DuplicateManager, MAX_ACTIVE_RUNS};
pub use store::{DuplicateRunDb, DUPLICATE_DB_MIGRATIONS};
