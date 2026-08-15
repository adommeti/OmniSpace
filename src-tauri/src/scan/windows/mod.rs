//! Windows-specific scanner adapter (compiled only on Windows).
//!
//! All Win32/FFI code for enumeration, metadata, long paths, reparse handling
//! and file identity lives here and nowhere else. Implemented in the scanner
//! phase using the `windows` crate; APIs are verified against official docs
//! at that time. Any `unsafe` required will be isolated in this module with a
//! safe wrapper and documented invariants (the crate-level `forbid(unsafe_code)`
//! will be relaxed for this module only, behind review).

use crate::domain::{CancellationToken, ScanOptions, ScanTarget};
use crate::error::AppError;

use super::traits::{ScanFailure, ScanOutcome, ScanSink, Scanner};

/// Production V1 scanner. Not implemented in Phase 00.
#[derive(Debug, Default)]
pub struct WindowsDirectoryScanner;

impl Scanner for WindowsDirectoryScanner {
    fn scan(
        &self,
        _target: &ScanTarget,
        _options: &ScanOptions,
        _sink: &mut dyn ScanSink,
        _cancellation: &CancellationToken,
    ) -> Result<ScanOutcome, ScanFailure> {
        Err(ScanFailure::Internal(AppError::not_implemented(
            "WindowsDirectoryScanner",
        )))
    }
}
