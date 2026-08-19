//! Application-wide typed error DTO (ARCHITECTURE.md §22).
//!
//! Every Tauri command returns `Result<T, AppError>`; the frontend mirror lives
//! in `src/lib/tauri/errors.ts`. Keep both in sync.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Coarse error classification the UI maps to remediation guidance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ErrorCategory {
    Validation,
    Permission,
    Filesystem,
    Network,
    Database,
    Import,
    Operation,
    Ai,
    Internal,
}

/// Structured, secret-free error crossing the IPC boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppError {
    /// Stable machine-readable code, e.g. `SCAN_NOT_FOUND`.
    pub code: String,
    pub category: ErrorCategory,
    /// Human-readable, safe to display.
    pub message: String,
    /// Optional safe, non-secret detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    pub retryable: bool,
    /// Path the error relates to, where appropriate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Preserved OS error code (Win32 / errno) where available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_code: Option<i32>,
}

impl ErrorCategory {
    /// Classify a Win32 error code. The 51–71 block plus 1231 are the network
    /// family (`ERROR_BAD_NETPATH`, `ERROR_NETNAME_DELETED`,
    /// `ERROR_UNEXP_NET_ERR`, `ERROR_NETWORK_UNREACHABLE`, ...), which is how a
    /// share that goes away mid-scan reports itself.
    pub fn for_os_code(code: i32) -> Self {
        match code {
            5 => ErrorCategory::Permission,
            51..=71 | 1231 => ErrorCategory::Network,
            _ => ErrorCategory::Filesystem,
        }
    }

    pub fn is_network_os_code(code: i32) -> bool {
        matches!(Self::for_os_code(code), ErrorCategory::Network)
    }
}

pub type AppResult<T> = Result<T, AppError>;

// ---------------------------------------------------------------------------
// Codes that carry behaviour (retry, remediation). Anything matching on these
// from Rust should use the constant, not the literal.
// ---------------------------------------------------------------------------

/// Another connection holds the write lock (`SQLITE_BUSY`/`SQLITE_LOCKED`).
/// Transient by nature: the same statement usually succeeds milliseconds later,
/// which is what [`crate::db::retry`] is for. This is the *only* database code
/// that is retryable.
pub const DB_BUSY: &str = "DB_BUSY";

/// The volume ran out of space — `SQLITE_FULL`, `ENOSPC`, `ERROR_DISK_FULL`.
/// Not retryable: the same bytes would go to the same full disk. The UI has to
/// tell the user to free space, which it cannot do from a generic
/// "a database error occurred".
pub const DISK_FULL: &str = "DISK_FULL";

/// Everything else SQLite rejected: a constraint violation, a corrupt page, a
/// schema mismatch. Never retryable.
pub const SQLITE_FAILURE: &str = "SQLITE_FAILURE";

/// Disk-full OS error numbers. `ERROR_DISK_FULL` (112) is the volume itself;
/// `ERROR_HANDLE_DISK_FULL` (39) is the same condition reported against an open
/// handle. On unix the single number is `ENOSPC`. These must stay
/// platform-gated: 39 is `ENOTEMPTY` on macOS, so a shared list would misread a
/// non-empty-directory failure as a full disk.
#[cfg(windows)]
const DISK_FULL_OS_CODES: [i32; 2] = [39, 112];
#[cfg(not(windows))]
const DISK_FULL_OS_CODES: [i32; 1] = [28];

impl AppError {
    pub fn new(
        category: ErrorCategory,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            category,
            message: message.into(),
            details: None,
            retryable: false,
            path: None,
            os_code: None,
        }
    }

    pub fn validation(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Validation, code, message)
    }

    pub fn internal(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Internal, code, message)
    }

    pub fn database(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Database, code, message)
    }

    /// A `.omniscan` package was rejected. Every refusal to import is this
    /// category, so the UI can offer one remediation for "that file is not a
    /// package this build will accept" (ADR-012).
    pub fn import(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Import, code, message)
    }

    /// Transient write-lock contention. Retryable, and the only database error
    /// that is (see [`DB_BUSY`]).
    pub fn db_busy(details: impl Into<String>) -> Self {
        Self::database(
            DB_BUSY,
            "The database is busy because another operation is writing to it",
        )
        .with_details(details)
        .retryable(true)
    }

    /// Out of disk space. Filesystem rather than Database even when SQLite
    /// raised it, so the UI has one rule for "free some space" no matter which
    /// subsystem hit the wall (see [`DISK_FULL`]).
    pub fn disk_full(details: impl Into<String>) -> Self {
        Self::new(
            ErrorCategory::Filesystem,
            DISK_FULL,
            "There is not enough free space on the disk",
        )
        .with_details(details)
    }

    /// Marker for interfaces scaffolded but not yet implemented in this phase.
    pub fn not_implemented(feature: &str) -> Self {
        Self::internal(
            "NOT_IMPLEMENTED",
            format!("{feature} is not implemented yet"),
        )
    }

    pub fn with_details(mut self, details: impl Into<String>) -> Self {
        self.details = Some(details.into());
        self
    }

    pub fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn with_os_code(mut self, os_code: i32) -> Self {
        self.os_code = Some(os_code);
        self
    }

    pub fn retryable(mut self, retryable: bool) -> Self {
        self.retryable = retryable;
        self
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{:?}/{}] {}", self.category, self.code, self.message)
    }
}

impl std::error::Error for AppError {}

/// Collapsing every `rusqlite::Error` into one opaque code makes a lock that
/// clears in 20 ms indistinguishable from a primary-key violation, and both
/// indistinguishable from a full disk. The three have nothing in common: the
/// first should be retried, the second must never be, and the third needs the
/// user to act. Only the codes below carry that distinction; everything else
/// keeps the historical [`SQLITE_FAILURE`] fallback.
impl From<rusqlite::Error> for AppError {
    fn from(err: rusqlite::Error) -> Self {
        use rusqlite::ErrorCode;
        if let rusqlite::Error::SqliteFailure(ffi, _) = &err {
            match ffi.code {
                ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked => {
                    return AppError::db_busy(err.to_string())
                }
                ErrorCode::DiskFull => return AppError::disk_full(err.to_string()),
                _ => {}
            }
        }
        let code = match &err {
            rusqlite::Error::SqliteFailure(_, _) => SQLITE_FAILURE,
            rusqlite::Error::QueryReturnedNoRows => "SQLITE_NO_ROWS",
            _ => "SQLITE_ERROR",
        };
        AppError::database(code, "A database error occurred").with_details(err.to_string())
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        let os_code = err.raw_os_error();
        // `ErrorKind::StorageFull` is what std decodes ENOSPC/ERROR_DISK_FULL
        // to; the raw check is the backstop for errors that arrived without a
        // decoded kind (custom errors wrapping a raw errno).
        let disk_full = err.kind() == std::io::ErrorKind::StorageFull
            || os_code.is_some_and(|c| DISK_FULL_OS_CODES.contains(&c));
        let mut app = if disk_full {
            AppError::disk_full(err.to_string())
        } else {
            let category = match err.kind() {
                std::io::ErrorKind::PermissionDenied => ErrorCategory::Permission,
                _ => ErrorCategory::Filesystem,
            };
            AppError::new(category, "IO_ERROR", err.to_string())
        };
        if let Some(code) = os_code {
            app = app.with_os_code(code);
        }
        app
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn serializes_camel_case_and_omits_empty_optionals() {
        let err = AppError::validation("SCAN_NOT_FOUND", "no such scan").with_os_code(5);
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["code"], "SCAN_NOT_FOUND");
        assert_eq!(json["category"], "validation");
        assert_eq!(json["retryable"], false);
        assert_eq!(json["osCode"], 5);
        assert!(json.get("details").is_none());
        assert!(json.get("path").is_none());
    }

    #[test]
    fn round_trips_through_serde() {
        let err = AppError::internal("X", "msg")
            .with_details("d")
            .with_path("C:\\tmp")
            .retryable(true);
        let json = serde_json::to_string(&err).unwrap();
        let back: AppError = serde_json::from_str(&json).unwrap();
        assert_eq!(back, err);
    }

    /// `ERROR_ACCESS_DENIED` on Windows, `EACCES` elsewhere. The number must be
    /// the platform's own: 13 is `ERROR_INVALID_DATA` on Windows and does not
    /// classify as a permission failure there.
    #[cfg(windows)]
    const ACCESS_DENIED: i32 = 5;
    #[cfg(not(windows))]
    const ACCESS_DENIED: i32 = 13;

    #[test]
    fn io_errors_preserve_os_code_and_permission_category() {
        let io = std::io::Error::from_raw_os_error(ACCESS_DENIED);
        let err: AppError = io.into();
        assert_eq!(err.os_code, Some(ACCESS_DENIED));
        assert_eq!(err.category, ErrorCategory::Permission);
    }

    /// Primary result codes from `sqlite3.h`.
    const SQLITE_BUSY: i32 = 5;
    const SQLITE_LOCKED: i32 = 6;
    const SQLITE_FULL: i32 = 13;
    const SQLITE_CONSTRAINT: i32 = 19;

    fn sqlite(code: i32) -> rusqlite::Error {
        rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), None)
    }

    #[test]
    fn lock_contention_is_its_own_retryable_code() {
        for raw in [SQLITE_BUSY, SQLITE_LOCKED] {
            let err: AppError = sqlite(raw).into();
            assert_eq!(err.code, DB_BUSY, "raw {raw}");
            assert_eq!(err.category, ErrorCategory::Database);
            assert!(err.retryable, "a lock that clears must be retryable");
            assert!(err.details.is_some(), "the SQLite text is kept as detail");
        }
    }

    #[test]
    fn a_full_disk_says_so_instead_of_a_database_error() {
        let err: AppError = sqlite(SQLITE_FULL).into();
        assert_eq!(err.code, DISK_FULL);
        assert_eq!(err.category, ErrorCategory::Filesystem);
        assert!(
            !err.retryable,
            "retrying writes the same bytes to the same full disk"
        );
        assert!(err.message.to_lowercase().contains("space"));
    }

    /// The distinction only pays off if everything else still fails hard: a
    /// constraint violation retried in a loop would spin forever.
    #[test]
    fn other_sqlite_failures_keep_the_opaque_non_retryable_fallback() {
        let err: AppError = sqlite(SQLITE_CONSTRAINT).into();
        assert_eq!(err.code, SQLITE_FAILURE);
        assert_eq!(err.category, ErrorCategory::Database);
        assert!(!err.retryable);
    }

    /// `ENOSPC` here; `ERROR_DISK_FULL`/`ERROR_HANDLE_DISK_FULL` on Windows.
    /// Only this platform's number is exercised by a run of the suite — the
    /// Windows numbers are asserted for shape below and covered for real only
    /// by the Windows CI job (ADR-011).
    #[cfg(windows)]
    const NO_SPACE: i32 = 112;
    #[cfg(not(windows))]
    const NO_SPACE: i32 = 28;

    #[test]
    fn io_disk_full_maps_to_the_same_code_as_sqlite_full() {
        let err: AppError = std::io::Error::from_raw_os_error(NO_SPACE).into();
        assert_eq!(err.code, DISK_FULL);
        assert_eq!(err.category, ErrorCategory::Filesystem);
        assert_eq!(err.os_code, Some(NO_SPACE), "the errno is still plumbed");
        assert!(!err.retryable);
    }

    /// A `StorageFull` kind with no OS number behind it (an error std built, or
    /// one a helper synthesised) must classify the same way.
    #[test]
    fn storage_full_kind_without_an_os_code_still_maps_to_disk_full() {
        let io = std::io::Error::new(std::io::ErrorKind::StorageFull, "no space left");
        let err: AppError = io.into();
        assert_eq!(err.code, DISK_FULL);
        assert_eq!(err.os_code, None);
    }

    /// Guard against widening the table onto a platform where the numbers mean
    /// something else: 39 is `ENOTEMPTY` on macOS/Linux.
    #[test]
    fn disk_full_os_codes_are_platform_specific() {
        #[cfg(windows)]
        assert_eq!(DISK_FULL_OS_CODES, [39, 112]);
        #[cfg(not(windows))]
        {
            assert_eq!(DISK_FULL_OS_CODES, [28]);
            let not_empty: AppError = std::io::Error::from_raw_os_error(39).into();
            assert_ne!(not_empty.code, DISK_FULL);
        }
    }

    #[test]
    fn ordinary_io_errors_are_unchanged() {
        let err: AppError = std::io::Error::from_raw_os_error(2).into();
        assert_eq!(err.code, "IO_ERROR");
        assert_eq!(err.category, ErrorCategory::Filesystem);
        assert_eq!(err.os_code, Some(2));
    }
}
