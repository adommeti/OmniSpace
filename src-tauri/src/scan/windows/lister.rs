//! The narrow seam between the platform-neutral walker and Win32.
//!
//! [`DirectoryLister`] is implemented by `win32::Win32Lister` (production,
//! Windows only) and by an in-memory fake in tests, so the walker's batching,
//! error preservation, cancellation, exclusion and reparse logic is verified
//! on every platform. Only the real listing/attribute/link-resolution calls
//! are Windows-specific.

use std::fmt;

use super::metadata::RawEntry;
use super::path::WinPath;

/// A preserved OS failure. `code` is the Win32 error code (`GetLastError`)
/// when one exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsError {
    pub code: Option<u32>,
    pub message: String,
}

impl OsError {
    pub fn win32(code: u32, message: impl Into<String>) -> Self {
        Self {
            code: Some(code),
            message: message.into(),
        }
    }

    pub fn other(message: impl Into<String>) -> Self {
        Self {
            code: None,
            message: message.into(),
        }
    }

    /// Value stored in `ScanErrorRecord::os_code` / `AppError::os_code`.
    pub fn os_code_i32(&self) -> Option<i32> {
        self.code.and_then(|c| i32::try_from(c).ok())
    }
}

impl fmt::Display for OsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code {
            Some(code) => write!(f, "{} (Win32 error {code})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// Streaming handle over one directory's entries (`FindNextFileW` loop).
/// Dropping it must close the underlying find handle.
pub trait DirIter: Send {
    /// Next entry, `Ok(None)` when exhausted. An `Err` ends the listing;
    /// entries already returned remain valid.
    fn next_entry(&mut self) -> Result<Option<RawEntry>, OsError>;
}

/// Minimal directory-listing capability. Every method takes an
/// extended-length path and must never touch the process current directory.
pub trait DirectoryLister: Send + Sync {
    /// Start listing `dir`. Failing to open (access denied, path gone,
    /// network unavailable, …) is the common non-fatal error.
    fn open_dir(&self, dir: &WinPath) -> Result<Box<dyn DirIter + '_>, OsError>;

    /// Attributes/timestamps of `path` itself (used for the scan root, which
    /// never appears in a parent listing). `name`/`name_wide` may be empty.
    fn stat(&self, path: &WinPath) -> Result<RawEntry, OsError>;

    /// Final (link-resolved, normalised) extended-length path of a directory.
    /// Only used to guard cycles when a follow policy is active.
    fn final_path(&self, dir: &WinPath) -> Result<WinPath, OsError>;
}
