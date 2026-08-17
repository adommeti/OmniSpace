//! Application storage layout (ARCHITECTURE.md §7).
//!
//! ```text
//! <root>/
//!   catalog.db
//!   scans/{scan-id}.db
//!   duplicates/{run-id}.db
//!   imports/
//!   cache/
//!   logs/
//! ```

use std::path::{Path, PathBuf};

use crate::domain::{DuplicateRunId, ScanId};
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    root: PathBuf,
}

impl AppDirs {
    /// `root` is the platform app-local data directory resolved by the caller
    /// (Tauri `app_local_data_dir` at runtime, a temp dir in tests).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn catalog_db(&self) -> PathBuf {
        self.root.join("catalog.db")
    }

    pub fn scans_dir(&self) -> PathBuf {
        self.root.join("scans")
    }

    pub fn duplicates_dir(&self) -> PathBuf {
        self.root.join("duplicates")
    }

    pub fn imports_dir(&self) -> PathBuf {
        self.root.join("imports")
    }

    /// Private scratch area a `.omniscan` import extracts into before its
    /// contents are validated. Never the final home of an installed scan
    /// (ADR-012 decision 2: that is `scans/`); callers create a uniquely
    /// named subdirectory here per import attempt and remove it when done.
    pub fn imports_staging_dir(&self) -> PathBuf {
        self.imports_dir().join(".staging")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Path of the database for `scan_id`. The id is validated so it can never
    /// escape `scans/` (defends against ids sourced from imported metadata).
    pub fn scan_db(&self, scan_id: &ScanId) -> AppResult<PathBuf> {
        validate_scan_id(scan_id)?;
        Ok(self.scans_dir().join(format!("{}.db", scan_id.as_str())))
    }

    /// Path of the database for `run_id`, validated the same way as a scan id.
    pub fn duplicate_run_db(&self, run_id: &DuplicateRunId) -> AppResult<PathBuf> {
        validate_duplicate_run_id(run_id)?;
        Ok(self
            .duplicates_dir()
            .join(format!("{}.db", run_id.as_str())))
    }

    /// Create the directory tree if missing.
    pub fn ensure(&self) -> AppResult<()> {
        for dir in [
            self.root.clone(),
            self.scans_dir(),
            self.duplicates_dir(),
            self.imports_dir(),
            self.cache_dir(),
            self.logs_dir(),
        ] {
            std::fs::create_dir_all(&dir)
                .map_err(|e| AppError::from(e).with_path(dir.to_string_lossy().into_owned()))?;
        }
        Ok(())
    }
}

/// Scan ids are opaque tokens: ASCII alphanumerics and `-`/`_`, 1..=64 chars.
pub fn validate_scan_id(scan_id: &ScanId) -> AppResult<()> {
    if is_opaque_id(scan_id.as_str()) {
        Ok(())
    } else {
        Err(AppError::validation(
            "INVALID_SCAN_ID",
            "Scan id must be 1-64 ASCII alphanumeric, '-' or '_' characters",
        ))
    }
}

/// Duplicate-run ids follow the same rule so a run id sourced from an imported
/// package can never escape `duplicates/`.
pub fn validate_duplicate_run_id(run_id: &DuplicateRunId) -> AppResult<()> {
    if is_opaque_id(run_id.as_str()) {
        Ok(())
    } else {
        Err(AppError::validation(
            "INVALID_DUPLICATE_RUN_ID",
            "Run id must be 1-64 ASCII alphanumeric, '-' or '_' characters",
        ))
    }
}

fn is_opaque_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_scan_id_validation() {
        let dirs = AppDirs::new("/tmp/omnispace-test-root");
        assert!(dirs.catalog_db().ends_with("catalog.db"));
        let db = dirs.scan_db(&ScanId::new("scan-01_A")).unwrap();
        assert!(db.ends_with("scans/scan-01_A.db"));

        let run = dirs
            .duplicate_run_db(&DuplicateRunId::new("dup-1_A"))
            .unwrap();
        assert!(run.ends_with("duplicates/dup-1_A.db"));

        for bad in ["", "../x", "a/b", "a\\b", "with space", &"x".repeat(65)] {
            let err = dirs.scan_db(&ScanId::new(bad)).unwrap_err();
            assert_eq!(err.code, "INVALID_SCAN_ID", "{bad:?} should be rejected");
            let err = dirs
                .duplicate_run_db(&DuplicateRunId::new(bad))
                .unwrap_err();
            assert_eq!(
                err.code, "INVALID_DUPLICATE_RUN_ID",
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn imports_staging_dir_is_private_and_nested_under_imports() {
        let dirs = AppDirs::new("/tmp/omnispace-test-root");
        let staging = dirs.imports_staging_dir();
        assert!(staging.ends_with("imports/.staging"));
        assert!(staging.starts_with(dirs.imports_dir()));
    }

    #[test]
    fn ensure_creates_tree_in_temp_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
        dirs.ensure().unwrap();
        assert!(dirs.scans_dir().is_dir());
        assert!(dirs.imports_dir().is_dir());
        assert!(dirs.cache_dir().is_dir());
        assert!(dirs.logs_dir().is_dir());
        assert!(dirs.duplicates_dir().is_dir());
    }
}
