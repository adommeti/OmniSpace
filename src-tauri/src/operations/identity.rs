//! Stable file identity for revalidation, where the platform can produce one
//! in the same encoding the scanner records (24 bytes: volume serial + file
//! id — see `scan::windows::lister::FileIdentity`).
//!
//! Comparing identity is what turns "same path, same size, same timestamp"
//! into a real answer: it is the only check that catches a file swapped for a
//! byte-identical impostor. Where the platform cannot supply one the caller
//! falls back to size and timestamp and says so, rather than pretending.

use std::path::Path;

#[cfg(windows)]
pub fn live_identity(path: &Path) -> Option<Vec<u8>> {
    use crate::scan::windows::path::WinPath;
    use crate::scan::windows::win32::Win32Lister;
    use crate::scan::windows::{DirectoryLister, FileInfoRequest};

    // The scanner's own seam: no new unsafe, and by construction the same
    // encoding on both sides of the comparison.
    let win = WinPath::from_internal(&crate::scan::api::internal_path_for(
        &path.to_string_lossy(),
    ));
    let info = Win32Lister
        .file_info(
            &win,
            FileInfoRequest {
                allocated_size: false,
                identity: true,
            },
        )
        .ok()?;
    info.identity.map(|id| id.to_bytes())
}

/// No identity outside Windows. Scans produced by the mock scanner do not
/// record one either, so the comparison is simply skipped rather than failing
/// every item.
#[cfg(not(windows))]
pub fn live_identity(_path: &Path) -> Option<Vec<u8>> {
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_stable_for_the_same_object_or_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        std::fs::write(&path, b"x").unwrap();
        let first = live_identity(&path);
        let second = live_identity(&path);
        assert_eq!(first, second);
        if cfg!(windows) {
            assert!(first.is_some(), "Windows supplies a file identity");
            assert_eq!(first.unwrap().len(), 24);
        } else {
            assert!(first.is_none(), "no identity encoding outside Windows");
        }
    }

    #[test]
    fn a_missing_path_has_no_identity() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(live_identity(&tmp.path().join("nope")).is_none());
    }
}
