//! Revalidation immediately before mutation (PRD FR-904,
//! SECURITY_AND_PRIVACY.md §7).
//!
//! A scan is a photograph. By the time the user confirms an operation the
//! filesystem has moved on, so nothing here trusts the scan row: it re-reads
//! the object and compares. An item that no longer matches is *rejected and
//! reported*, never quietly operated on and never quietly dropped.
//!
//! What can be compared depends on the platform. Existence, object type, size
//! and modification time are always available. A stable file identity is
//! compared only when the scan recorded one *and* the platform can produce one
//! in the same encoding — that is Windows today (ADR-010).

use std::fs;
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::domain::{ItemIssue, ObjectType};

use super::plan::ResolvedItem;

/// What the filesystem says right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveFacts {
    pub object_type: ObjectType,
    pub size: u64,
    pub modified_at: Option<i64>,
    pub identity: Option<Vec<u8>>,
}

/// Why an item must not be operated on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub issue: ItemIssue,
    pub os_code: Option<i32>,
    pub message: String,
}

impl Rejection {
    fn new(issue: ItemIssue, message: impl Into<String>) -> Self {
        Self {
            issue,
            os_code: None,
            message: message.into(),
        }
    }

    pub fn io(err: &std::io::Error) -> Self {
        let issue = match err.kind() {
            std::io::ErrorKind::NotFound => ItemIssue::Missing,
            std::io::ErrorKind::PermissionDenied => ItemIssue::Inaccessible,
            _ => ItemIssue::FailedIo,
        };
        Self {
            issue,
            os_code: err.raw_os_error(),
            message: err.to_string(),
        }
    }
}

/// Read the object without following links: a symlink is an object in its own
/// right here, exactly as the scanner recorded it.
pub fn inspect(path: &Path) -> Result<LiveFacts, Rejection> {
    let meta = fs::symlink_metadata(path).map_err(|e| Rejection::io(&e))?;
    let object_type = if meta.file_type().is_symlink() {
        ObjectType::ReparsePoint
    } else if meta.is_dir() {
        ObjectType::Directory
    } else if meta.is_file() {
        ObjectType::File
    } else {
        ObjectType::Other
    };
    Ok(LiveFacts {
        object_type,
        size: meta.len(),
        modified_at: modified_ms(&meta),
        identity: super::identity::live_identity(path),
    })
}

/// Compare the live object with what the scan recorded.
///
/// Directories are checked for existence and type only: a directory's own row
/// carries no size and its modification time changes whenever a child does,
/// so comparing either would reject every directory operation for no reason.
pub fn revalidate(item: &ResolvedItem) -> Result<LiveFacts, Rejection> {
    let live = inspect(&item.source)?;

    if live.object_type != item.object_type {
        return Err(Rejection::new(
            ItemIssue::Replaced,
            format!(
                "This path is now a {} where the scan found a {}",
                describe(live.object_type),
                describe(item.object_type)
            ),
        ));
    }

    // Identity beats every other comparison: a replacement that happens to
    // match size and timestamp is still a different object.
    if let (Some(before), Some(now)) = (item.identity.as_ref(), live.identity.as_ref()) {
        if before != now {
            return Err(Rejection::new(
                ItemIssue::Replaced,
                "A different file now has this path",
            ));
        }
    }

    if item.object_type == ObjectType::File {
        if live.size != item.size {
            return Err(Rejection::new(
                ItemIssue::Changed,
                format!(
                    "The file is now {} bytes; the scan saw {}",
                    live.size, item.size
                ),
            ));
        }
        if let (Some(before), Some(now)) = (item.modified_at, live.modified_at) {
            if before != now {
                return Err(Rejection::new(
                    ItemIssue::Changed,
                    "The file was modified after the scan",
                ));
            }
        }
    }

    Ok(live)
}

/// Confirm nothing moved between the check and the syscall. Cheap, and it
/// closes the window in which our own preview→confirm→execute round trip
/// could be raced. It cannot close the kernel-level window between this call
/// and the mutation itself; no path-based API can.
pub fn still_matches(path: &Path, expected: &LiveFacts) -> Result<(), Rejection> {
    let now = inspect(path)?;
    if now.object_type != expected.object_type
        || now.size != expected.size
        || now.modified_at != expected.modified_at
        || now.identity != expected.identity
    {
        return Err(Rejection::new(
            ItemIssue::Changed,
            "The object changed while the operation was running",
        ));
    }
    Ok(())
}

fn describe(object_type: ObjectType) -> &'static str {
    match object_type {
        ObjectType::File => "file",
        ObjectType::Directory => "folder",
        ObjectType::ReparsePoint => "link",
        ObjectType::Other => "special object",
    }
}

/// Modification time as unix milliseconds, matching what the scanner records.
pub fn modified_ms(meta: &fs::Metadata) -> Option<i64> {
    let time = meta.modified().ok()?;
    match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).ok(),
        Err(e) => i64::try_from(e.duration().as_millis()).ok().map(|ms| -ms),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::domain::{NodeId, ScanId};
    use std::path::PathBuf;

    fn item(path: &Path, size: u64, modified_at: Option<i64>) -> ResolvedItem {
        ResolvedItem {
            scan_id: ScanId::new("scan-1"),
            node_id: NodeId(2),
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            display_path: path.to_string_lossy().into_owned(),
            source: PathBuf::from(path),
            object_type: ObjectType::File,
            size,
            modified_at,
            identity: None,
            destination: None,
            destination_display: None,
            relative: String::new(),
            issue: None,
        }
    }

    #[test]
    fn a_file_that_still_matches_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        fs::write(&path, b"12345").unwrap();
        let live = inspect(&path).unwrap();
        let it = item(&path, 5, live.modified_at);
        assert_eq!(revalidate(&it).unwrap().size, 5);
    }

    #[test]
    fn a_missing_file_is_missing_not_a_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("gone.bin");
        let rejection = revalidate(&item(&path, 5, None)).unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Missing);
        assert!(rejection.os_code.is_some(), "the OS code is preserved");
    }

    #[test]
    fn a_resized_file_is_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        fs::write(&path, b"12345").unwrap();
        let rejection = revalidate(&item(&path, 9, None)).unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Changed);
    }

    #[test]
    fn a_same_size_rewrite_is_caught_by_the_timestamp() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        fs::write(&path, b"aaaaa").unwrap();
        let it = item(&path, 5, Some(0));
        let rejection = revalidate(&it).unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Changed);
    }

    #[test]
    fn a_file_replaced_by_a_directory_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        fs::create_dir(&path).unwrap();
        let rejection = revalidate(&item(&path, 5, None)).unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Replaced);
    }

    #[test]
    fn the_second_look_rejects_an_object_that_moved_underneath_it() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        fs::write(&path, b"12345").unwrap();
        let facts = inspect(&path).unwrap();
        assert!(still_matches(&path, &facts).is_ok());

        fs::write(&path, b"123456789").unwrap();
        let rejection = still_matches(&path, &facts).unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Changed);
    }
}
