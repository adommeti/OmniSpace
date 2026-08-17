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

impl From<rusqlite::Error> for AppError {
    fn from(err: rusqlite::Error) -> Self {
        let code = match &err {
            rusqlite::Error::SqliteFailure(_, _) => "SQLITE_FAILURE",
            rusqlite::Error::QueryReturnedNoRows => "SQLITE_NO_ROWS",
            _ => "SQLITE_ERROR",
        };
        AppError::database(code, "A database error occurred").with_details(err.to_string())
    }
}

impl From<std::io::Error> for AppError {
    fn from(err: std::io::Error) -> Self {
        let category = match err.kind() {
            std::io::ErrorKind::PermissionDenied => ErrorCategory::Permission,
            _ => ErrorCategory::Filesystem,
        };
        let mut app = AppError::new(category, "IO_ERROR", err.to_string());
        if let Some(code) = err.raw_os_error() {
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
}
