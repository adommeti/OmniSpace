use crate::domain::{
    FileRecord, ScanControl, ScanErrorRecord, ScanOptions, ScanProgress, ScanTarget,
};
use crate::error::AppError;

/// Receives scanner output. Implemented by the DB writer pipeline (later phase)
/// and by in-memory collectors in tests. Batches are bounded by `ScanOptions::batch_size`.
pub trait ScanSink: Send {
    /// A batch of records ready to be committed.
    fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), AppError>;
    /// A non-fatal error; must be preserved, never dropped.
    fn error(&mut self, error: ScanErrorRecord) -> Result<(), AppError>;
    /// Throttled progress snapshot.
    fn progress(&mut self, progress: ScanProgress) -> Result<(), AppError>;
}

/// Why a scan stopped before completing normally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanFailure {
    Cancelled,
    /// The root itself could not be opened; nothing meaningful was produced.
    RootInaccessible(AppError),
    /// The sink (DB writer) failed and the scan cannot continue.
    Sink(AppError),
    Internal(AppError),
}

impl From<ScanFailure> for AppError {
    fn from(failure: ScanFailure) -> Self {
        match failure {
            ScanFailure::Cancelled => AppError::new(
                crate::ErrorCategory::Operation,
                "SCAN_CANCELLED",
                "Scan cancelled",
            ),
            ScanFailure::RootInaccessible(e) | ScanFailure::Sink(e) | ScanFailure::Internal(e) => e,
        }
    }
}

/// Final tallies for a completed scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanOutcome {
    pub files_seen: u64,
    pub folders_seen: u64,
    pub logical_bytes: u64,
    /// Sum of known allocated sizes only.
    pub allocated_bytes: u64,
    pub errors: u64,
}

/// Platform-agnostic enumeration contract (ARCHITECTURE.md §5).
///
/// Implementations: `MockScanner` (dev/tests), `WindowsDirectoryScanner`
/// (production). Implementations must be bounded (no unbounded spawn),
/// cancellation-aware, and must preserve OS error codes.
///
/// `control` carries both cancellation and the pause gate. Pause must be
/// honoured at a *job* boundary — after a directory is fully enumerated and its
/// handles are closed — so a paused scan keeps no filesystem handle open
/// (important for SMB targets).
pub trait Scanner: Send + Sync {
    fn scan(
        &self,
        target: &ScanTarget,
        options: &ScanOptions,
        sink: &mut dyn ScanSink,
        control: &ScanControl,
    ) -> Result<ScanOutcome, ScanFailure>;
}
