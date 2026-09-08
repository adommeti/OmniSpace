//! Stable file identity for revalidation, where the platform can produce one
//! in the same encoding the scanner records (24 bytes: volume serial + file
//! id — see `scan::windows::lister::FileIdentity`).
//!
//! Comparing identity is what turns "same path, same size, same timestamp"
//! into a real answer: it is the only check that catches a file swapped for a
//! byte-identical impostor. Where the platform cannot supply one the caller
//! falls back to size and timestamp and says so, rather than pretending.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// What revalidation can actually prove on this build's platform, so the
/// confirmation can say which check applies instead of implying the strong
/// one everywhere (issue #10, ADR-010 decision 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Revalidation {
    /// Existence, object type, size, modification time and the stable 24-byte
    /// file identity: a byte-identical replacement is detected.
    FileIdentity,
    /// Existence, object type, size and modification time only.
    SizeAndTime,
}

/// Which of the two [`Revalidation`] answers this platform can give.
///
/// One body compiled everywhere -- `cfg!` rather than `#[cfg]` -- so the test
/// below sees both arms on every platform and the two builds cannot drift.
pub fn revalidation_strength() -> Revalidation {
    if cfg!(windows) {
        Revalidation::FileIdentity
    } else {
        Revalidation::SizeAndTime
    }
}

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

    /// The claim and the fact, in one assertion: the preview may only say
    /// "file identity" on a platform that actually produces one.
    #[test]
    fn the_reported_strength_matches_what_the_platform_can_produce() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        std::fs::write(&path, b"x").unwrap();
        let expected = if live_identity(&path).is_some() {
            Revalidation::FileIdentity
        } else {
            Revalidation::SizeAndTime
        };
        assert_eq!(revalidation_strength(), expected);
    }

    /// Wire name the TypeScript DTO reads. Twin: `Revalidation` in
    /// src/lib/tauri/dto/operations.ts.
    #[test]
    fn strengths_serialize_camel_case() {
        assert_eq!(
            serde_json::to_string(&Revalidation::FileIdentity).expect("serialises"),
            "\"fileIdentity\""
        );
        assert_eq!(
            serde_json::to_string(&Revalidation::SizeAndTime).expect("serialises"),
            "\"sizeAndTime\""
        );
    }
}
