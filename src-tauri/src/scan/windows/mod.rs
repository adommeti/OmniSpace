//! Windows scanner adapter (ARCHITECTURE.md §5 "Windows implementation").
//!
//! Layout:
//!
//! * `path`      — long-path-safe internal/display path adapter (all platforms);
//! * `metadata`  — `WIN32_FIND_DATAW` view + FILETIME/attribute conversions (all platforms);
//! * `reparse`   — reparse tags and follow policy (all platforms);
//! * `exclude`   — exclusion pattern matcher (all platforms);
//! * `lister`    — the `DirectoryLister` seam (all platforms);
//! * `enumerate` — bounded worker-pool walker implementing `Scanner` (all platforms);
//! * `win32`     — Win32/unsafe enumeration + per-file metadata, Windows only;
//! * `win32_owner` — Win32/unsafe owner SID + SID→account lookups, Windows only.
//!
//! `win32*.rs` are the only files in the crate allowed to use `unsafe`
//! (ADR-005/ADR-006).
//!
//! On macOS/Linux everything but `win32` compiles and is unit-tested against
//! an in-memory fake lister; the Windows integration tests live in
//! `tests/windows_scanner.rs` and must pass on Windows before this phase is
//! called complete.

pub mod enumerate;
pub mod exclude;
pub mod lister;
pub mod metadata;
pub mod path;
pub mod reparse;
#[cfg(windows)]
pub mod win32;
#[cfg(windows)]
pub mod win32_owner;

#[cfg(test)]
pub(crate) mod fake;

pub use enumerate::{
    EnumeratorConfig, WindowsDirectoryScanner, PHASE_ENUMERATE, PHASE_METADATA, PHASE_REPARSE,
};
pub use lister::{DirIter, DirectoryLister, FileIdentity, FileInfo, FileInfoRequest, OsError};
pub use metadata::RawEntry;
pub use path::WinPath;
pub use reparse::ReparseKind;

#[cfg(windows)]
pub use win32::Win32Lister;
#[cfg(windows)]
pub use win32_owner::{Win32OwnerEnricher, Win32SidResolver};

#[cfg(windows)]
impl WindowsDirectoryScanner<Win32Lister> {
    /// Production scanner over kernel32.
    pub fn new(config: EnumeratorConfig) -> Self {
        Self::with_lister(std::sync::Arc::new(Win32Lister), config)
    }
}

/// `ScannerFactory` producing the production Windows scanner. One shared
/// scanner instance serves every scan; per-scan state lives in `scan()`.
#[cfg(windows)]
#[derive(Debug)]
pub struct WindowsScannerFactory {
    scanner: std::sync::Arc<WindowsDirectoryScanner<Win32Lister>>,
}

#[cfg(windows)]
impl WindowsScannerFactory {
    pub fn new(config: EnumeratorConfig) -> Self {
        Self {
            scanner: std::sync::Arc::new(WindowsDirectoryScanner::new(config)),
        }
    }
}

#[cfg(windows)]
impl Default for WindowsScannerFactory {
    fn default() -> Self {
        Self::new(EnumeratorConfig::default())
    }
}

#[cfg(windows)]
impl super::factory::ScannerFactory for WindowsScannerFactory {
    fn create(
        &self,
        _target: &crate::domain::ScanTarget,
        _options: &crate::domain::ScanOptions,
    ) -> crate::error::AppResult<std::sync::Arc<dyn super::traits::Scanner>> {
        Ok(std::sync::Arc::clone(&self.scanner) as std::sync::Arc<dyn super::traits::Scanner>)
    }
}
