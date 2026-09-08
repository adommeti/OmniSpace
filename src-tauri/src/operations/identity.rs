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

use crate::domain::ObjectType;

use super::plan::ResolvedItem;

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

/// What this specific batch's revalidation can actually promise, not just
/// what the platform is capable of.
///
/// `revalidate` (see `operations::validate`) compares identity only when the
/// scan row *also* recorded one: a Quick-profile scan, or a Custom scan with
/// the identity toggle off, leaves `ResolvedItem::identity` empty even on
/// Windows, and the comparison silently falls back to size and modification
/// time for that item. The preview must report that fallback rather than the
/// platform's best case, so it downgrades to [`Revalidation::SizeAndTime`]
/// whenever any file item in the batch has no recorded identity. Directories
/// are excluded from the check: `revalidate` never compares their identity,
/// size or modification time (they carry none of the above), so a
/// directory-only batch is judged on platform capability alone.
pub fn preview_revalidation(items: &[ResolvedItem]) -> Revalidation {
    preview_revalidation_with(revalidation_strength(), items)
}

/// [`preview_revalidation`] with the platform capability taken as a
/// parameter instead of read from `revalidation_strength()`, so the downgrade
/// rule is provable on every platform rather than only on Windows: without
/// this seam, `capability` is fixed to [`Revalidation::SizeAndTime`] on
/// every non-Windows build and no test run there can ever observe the
/// `FileIdentity` branch.
fn preview_revalidation_with(capability: Revalidation, items: &[ResolvedItem]) -> Revalidation {
    let every_file_has_identity = items
        .iter()
        .filter(|item| item.object_type == ObjectType::File)
        .all(|item| item.identity.is_some());
    if capability == Revalidation::FileIdentity && every_file_has_identity {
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
    use crate::domain::{NodeId, ScanId};
    use std::path::PathBuf;

    fn item(object_type: ObjectType, identity: Option<Vec<u8>>) -> ResolvedItem {
        ResolvedItem {
            scan_id: ScanId::new("scan-1"),
            node_id: NodeId(1),
            name: "a".into(),
            display_path: "C:\\a".into(),
            source: PathBuf::from("C:\\a"),
            object_type,
            size: 0,
            modified_at: None,
            identity,
            destination: None,
            destination_display: None,
            relative: String::new(),
            issue: None,
        }
    }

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

    /// Every file item carries an identity: the preview can promise whatever
    /// the platform is capable of, and only that -- a weak capability still
    /// downgrades even though every item is fine. Driving `capability`
    /// explicitly (rather than through `revalidation_strength()`) means this
    /// holds on every platform the tests run on, not only Windows.
    #[test]
    fn preview_matches_capability_when_every_file_has_identity() {
        let items = [
            item(ObjectType::File, Some(vec![1; 24])),
            item(ObjectType::File, Some(vec![2; 24])),
        ];
        assert_eq!(
            preview_revalidation_with(Revalidation::FileIdentity, &items),
            Revalidation::FileIdentity
        );
        assert_eq!(
            preview_revalidation_with(Revalidation::SizeAndTime, &items),
            Revalidation::SizeAndTime
        );
    }

    /// A Quick-profile scan (or Custom with the identity toggle off) leaves
    /// `identity` empty on a file item even on a platform that can produce
    /// one: `revalidate` falls back to size and time for that item, so the
    /// preview must say so rather than claim the platform's best case --
    /// the downgrade must fire even when `capability` is the strong
    /// `FileIdentity`, which is the one case a Windows-only test cannot
    /// prove from a non-Windows run.
    #[test]
    fn preview_downgrades_when_a_file_item_has_no_identity() {
        let items = [
            item(ObjectType::File, Some(vec![1; 24])),
            item(ObjectType::File, None),
        ];
        assert_eq!(
            preview_revalidation_with(Revalidation::FileIdentity, &items),
            Revalidation::SizeAndTime
        );
        assert_eq!(
            preview_revalidation_with(Revalidation::SizeAndTime, &items),
            Revalidation::SizeAndTime
        );
    }

    /// Directories never carry an identity -- `revalidate` never compares
    /// theirs -- so a directory-only batch is judged on platform capability
    /// alone, not dragged down by the field being unset.
    #[test]
    fn preview_ignores_missing_identity_on_directories() {
        let items = [
            item(ObjectType::Directory, None),
            item(ObjectType::Directory, None),
        ];
        assert_eq!(
            preview_revalidation_with(Revalidation::FileIdentity, &items),
            Revalidation::FileIdentity
        );
        assert_eq!(
            preview_revalidation_with(Revalidation::SizeAndTime, &items),
            Revalidation::SizeAndTime
        );
    }

    /// The public function delegates to the real platform capability -- the
    /// one thing `preview_revalidation_with` cannot itself prove.
    #[test]
    fn preview_revalidation_delegates_to_platform_capability() {
        let items = [
            item(ObjectType::File, Some(vec![1; 24])),
            item(ObjectType::File, Some(vec![2; 24])),
        ];
        assert_eq!(preview_revalidation(&items), revalidation_strength());
    }
}
