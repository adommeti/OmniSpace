//! Platform-neutral view of one directory entry as returned by
//! `FindFirstFileExW`/`FindNextFileW` (`WIN32_FIND_DATAW`) plus the pure
//! conversions applied to it. Nothing here touches Win32 directly, so it is
//! unit-tested on every platform.

use crate::domain::ObjectType;

use super::reparse::{is_link_tag, ReparseKind};

/// `FILE_ATTRIBUTE_DIRECTORY` (winnt.h).
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
/// `FILE_ATTRIBUTE_REPARSE_POINT` (winnt.h).
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Milliseconds between 1601-01-01 (FILETIME epoch) and 1970-01-01.
const FILETIME_UNIX_OFFSET_MS: i64 = 11_644_473_600_000;

/// One raw entry from a directory listing. Names stay in UTF-16 so the
/// child path can be re-opened exactly even when the name is not valid
/// Unicode (unpaired surrogates); `name` is the lossy text used for display
/// and storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEntry {
    pub name_wide: Vec<u16>,
    pub name: String,
    /// Raw `dwFileAttributes`.
    pub attributes: u32,
    /// Logical size (`nFileSizeHigh << 32 | nFileSizeLow`).
    pub size: u64,
    /// `ftCreationTime` as 100-ns intervals since 1601 (0 = unknown).
    pub created_filetime: u64,
    /// `ftLastWriteTime` as 100-ns intervals since 1601 (0 = unknown).
    pub modified_filetime: u64,
    /// `dwReserved0`; only meaningful when the reparse attribute is set.
    pub reserved0: u32,
}

impl RawEntry {
    pub fn is_directory(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_DIRECTORY != 0
    }

    pub fn is_reparse_point(&self) -> bool {
        self.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }

    pub fn reparse_tag(&self) -> Option<u32> {
        self.is_reparse_point().then_some(self.reserved0)
    }

    /// `true` for the `.` / `..` pseudo-entries every listing contains.
    pub fn is_dot_entry(&self) -> bool {
        matches!(self.name_wide.as_slice(), [0x2E] | [0x2E, 0x2E])
    }

    /// Storage classification (ARCHITECTURE.md §14):
    /// * plain directory → `Directory`;
    /// * directory reparse point (junction, mount point, dir symlink, …) → `ReparsePoint`;
    /// * file that is a symbolic link → `ReparsePoint`;
    /// * file carrying a non-link reparse tag (WOF/compact.exe, dedup, cloud
    ///   placeholder, …) → `File` — it is real data with a real logical size.
    pub fn object_type(&self) -> ObjectType {
        match (self.is_directory(), self.reparse_tag()) {
            (true, None) => ObjectType::Directory,
            (true, Some(_)) => ObjectType::ReparsePoint,
            (false, Some(tag)) if is_link_tag(tag) => ObjectType::ReparsePoint,
            (false, _) => ObjectType::File,
        }
    }

    pub fn reparse_kind(&self) -> Option<ReparseKind> {
        self.reparse_tag().map(ReparseKind::from_tag)
    }
}

/// Convert a `FILETIME` (100 ns since 1601-01-01 UTC) to unix milliseconds.
/// Zero means "not set" and maps to `None`.
pub fn filetime_to_unix_ms(filetime: u64) -> Option<i64> {
    if filetime == 0 {
        return None;
    }
    let ms_since_1601 = i64::try_from(filetime / 10_000).ok()?;
    Some(ms_since_1601 - FILETIME_UNIX_OFFSET_MS)
}

/// Combine the two 32-bit halves Win32 uses for 64-bit quantities.
pub fn combine_u64(high: u32, low: u32) -> u64 {
    (u64::from(high) << 32) | u64::from(low)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::windows::reparse::{IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_WOF};

    fn entry(attributes: u32, reserved0: u32) -> RawEntry {
        RawEntry {
            name_wide: "x".encode_utf16().collect(),
            name: "x".into(),
            attributes,
            size: 0,
            created_filetime: 0,
            modified_filetime: 0,
            reserved0,
        }
    }

    #[test]
    fn filetime_conversion_matches_known_values() {
        // 2001-09-09T01:46:40Z == 1_000_000_000 unix seconds.
        let ft = (1_000_000_000_000i64 + FILETIME_UNIX_OFFSET_MS) as u64 * 10_000;
        assert_eq!(filetime_to_unix_ms(ft), Some(1_000_000_000_000));
        assert_eq!(filetime_to_unix_ms(0), None);
        // 1601 epoch itself is a valid (negative) unix time.
        assert_eq!(filetime_to_unix_ms(1), Some(-FILETIME_UNIX_OFFSET_MS));
        assert_eq!(combine_u64(1, 2), (1u64 << 32) | 2);
    }

    #[test]
    fn classifies_directories_files_and_reparse_points() {
        assert_eq!(entry(0x10, 0).object_type(), ObjectType::Directory);
        assert_eq!(entry(0x20, 0).object_type(), ObjectType::File);
        assert_eq!(
            entry(0x10 | 0x400, IO_REPARSE_TAG_MOUNT_POINT).object_type(),
            ObjectType::ReparsePoint
        );
        // compact.exe / WOF-compressed file: still a file with real bytes.
        assert_eq!(
            entry(0x20 | 0x400, IO_REPARSE_TAG_WOF).object_type(),
            ObjectType::File
        );
        assert_eq!(
            entry(0x20 | 0x400, IO_REPARSE_TAG_WOF).reparse_tag(),
            Some(IO_REPARSE_TAG_WOF)
        );
        // reserved0 is garbage unless the reparse attribute is set.
        assert_eq!(entry(0x20, 0xDEAD).reparse_tag(), None);
    }

    #[test]
    fn dot_entries_are_detected_by_exact_wide_name() {
        let mut e = entry(0x10, 0);
        e.name_wide = vec![0x2E];
        assert!(e.is_dot_entry());
        e.name_wide = vec![0x2E, 0x2E];
        assert!(e.is_dot_entry());
        e.name_wide = vec![0x2E, 0x2E, 0x2E];
        assert!(!e.is_dot_entry());
    }
}
