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

/// Volume-scoped stable identity of a file (ARCHITECTURE.md §14).
///
/// Wire/storage form (`FileRecord::file_identity`, 24 bytes): the volume
/// serial number (8 bytes, little-endian) followed by the 128-bit file id as
/// returned by `FileIdInfo`. NTFS fills the low 64 bits (its 48-bit MFT
/// record + sequence number); ReFS uses all 128 bits, which is why the 64-bit
/// `BY_HANDLE_FILE_INFORMATION` id is *not* used — it is not unique on ReFS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub volume_serial: u64,
    pub file_id: [u8; 16],
}

impl FileIdentity {
    pub const LEN: usize = 24;

    pub fn to_bytes(self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::LEN);
        out.extend_from_slice(&self.volume_serial.to_le_bytes());
        out.extend_from_slice(&self.file_id);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::LEN {
            return None;
        }
        let mut serial = [0u8; 8];
        serial.copy_from_slice(&bytes[..8]);
        let mut file_id = [0u8; 16];
        file_id.copy_from_slice(&bytes[8..]);
        Some(Self {
            volume_serial: u64::from_le_bytes(serial),
            file_id,
        })
    }
}

/// Per-file metadata that needs a handle (`GetFileInformationByHandleEx`),
/// as opposed to what a directory listing already yields. Every field is
/// optional on purpose: a filesystem/API combination that cannot answer
/// leaves the field `None` and the record says "unavailable" — never a
/// substituted logical size (ARCHITECTURE.md §13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileInfo {
    /// `FILE_STANDARD_INFO.AllocationSize` — bytes the file occupies on the
    /// volume (cluster-rounded; reflects compression/sparseness on NTFS).
    pub allocated_size: Option<u64>,
    /// `FILE_STANDARD_INFO.NumberOfLinks` (reported with `identity`).
    pub hard_link_count: Option<u32>,
    /// `FileIdInfo` identity when the volume reports one.
    pub identity: Option<FileIdentity>,
}

/// Which pieces of [`FileInfo`] the caller wants; lets the adapter skip the
/// second query (`FileIdInfo`) when identity is not requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileInfoRequest {
    pub allocated_size: bool,
    pub identity: bool,
}

impl FileInfoRequest {
    pub fn any(self) -> bool {
        self.allocated_size || self.identity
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

    /// Handle-based metadata for one *file* (allocated size, link count,
    /// identity). Never follows a reparse point: the information describes
    /// the object at `path` itself. Called only when the scan profile asks
    /// for at least one of the fields.
    fn file_info(&self, path: &WinPath, request: FileInfoRequest) -> Result<FileInfo, OsError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_round_trips_through_24_bytes() {
        let id = FileIdentity {
            volume_serial: 0x0102_0304_0506_0708,
            file_id: [7; 16],
        };
        let bytes = id.to_bytes();
        assert_eq!(bytes.len(), FileIdentity::LEN);
        assert_eq!(FileIdentity::from_bytes(&bytes), Some(id));
        assert_eq!(FileIdentity::from_bytes(&bytes[1..]), None);
    }
}
