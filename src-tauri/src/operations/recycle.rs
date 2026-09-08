//! Where a Recycle Bin can exist, decided from the path shape plus one
//! drive-type answer. Preview (`service::assign_destinations`) and execution
//! (`windows::ShellMutator::recycle`) share this so a refusal is never a
//! run-time surprise (issue #86). TS twin: `recycleBinFor` in
//! src/lib/validation/paths.ts.

use crate::locations::VolumeKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecycleBin {
    /// Local fixed or removable volume: the Shell can recycle here.
    Present,
    /// UNC share, device namespace, mapped/optical/unknown drive: refuse.
    Absent,
    /// Not a Windows-shaped path (relative, POSIX): the path says nothing;
    /// preview leaves it alone, execution refuses anything but `Present`.
    Unknown,
}

/// `drive_kind` answers the platform's drive-type question for one letter.
/// Kept as a parameter rather than called directly so this stays pure and
/// testable on every platform: [`platform_drive_kind`] is the only caller
/// that reaches an OS API, and it does so only on Windows.
pub fn recycle_bin_for(path: &str, drive_kind: impl FnOnce(char) -> VolumeKind) -> RecycleBin {
    let extended = path.strip_prefix("\\\\?\\");
    let stripped = extended.unwrap_or(path);
    // `\\server\share`, `\\?\UNC\server\share`, `\\.\PhysicalDrive0`.
    if stripped.starts_with("\\\\") || stripped.starts_with("UNC\\") {
        return RecycleBin::Absent;
    }
    let mut chars = stripped.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => match drive_kind(letter) {
            VolumeKind::Fixed | VolumeKind::Removable => RecycleBin::Present,
            VolumeKind::Mapped | VolumeKind::Optical | VolumeKind::Unknown => RecycleBin::Absent,
        },
        // `\\?\Volume{guid}\...` and any other extended form without a letter.
        _ if extended.is_some() => RecycleBin::Absent,
        _ => RecycleBin::Unknown,
    }
}

/// The platform's drive-type answer. Windows asks `GetDriveTypeW` (the
/// unsafe call stays in `windows.rs`, the only operations file allowed
/// unsafe); elsewhere there is no drive letter to ask about.
#[cfg(windows)]
pub fn platform_drive_kind(letter: char) -> VolumeKind {
    super::windows::drive_kind(letter)
}

#[cfg(not(windows))]
pub fn platform_drive_kind(_letter: char) -> VolumeKind {
    VolumeKind::Unknown
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn kind(letter: char) -> VolumeKind {
        match letter.to_ascii_uppercase() {
            'C' => VolumeKind::Fixed,
            'E' => VolumeKind::Removable,
            'Z' => VolumeKind::Mapped,
            'F' => VolumeKind::Optical,
            _ => VolumeKind::Unknown,
        }
    }

    #[test]
    fn a_local_fixed_or_removable_volume_has_one() {
        assert_eq!(
            recycle_bin_for("C:\\Users\\a.txt", kind),
            RecycleBin::Present
        );
        assert_eq!(
            recycle_bin_for("\\\\?\\C:\\Users\\a.txt", kind),
            RecycleBin::Present
        );
        assert_eq!(recycle_bin_for("E:\\a.txt", kind), RecycleBin::Present);
        assert_eq!(recycle_bin_for("c:\\lower.txt", kind), RecycleBin::Present);
    }

    #[test]
    fn a_share_a_mapped_drive_or_a_device_path_has_none() {
        assert_eq!(
            recycle_bin_for("\\\\fs01\\eng\\a.txt", kind),
            RecycleBin::Absent
        );
        assert_eq!(
            recycle_bin_for("\\\\?\\UNC\\fs01\\eng\\a.txt", kind),
            RecycleBin::Absent
        );
        assert_eq!(
            recycle_bin_for("Z:\\archive\\a.txt", kind),
            RecycleBin::Absent
        );
        assert_eq!(recycle_bin_for("F:\\iso\\a.txt", kind), RecycleBin::Absent);
        assert_eq!(recycle_bin_for("G:\\a.txt", kind), RecycleBin::Absent);
        assert_eq!(
            recycle_bin_for("\\\\.\\PhysicalDrive0", kind),
            RecycleBin::Absent
        );
        assert_eq!(
            recycle_bin_for("\\\\?\\Volume{0000}\\a.txt", kind),
            RecycleBin::Absent
        );
    }

    #[test]
    fn a_path_with_no_windows_shape_says_nothing() {
        assert_eq!(
            recycle_bin_for("relative\\a.txt", kind),
            RecycleBin::Unknown
        );
        assert_eq!(recycle_bin_for("/tmp/a.txt", kind), RecycleBin::Unknown);
    }

    #[test]
    fn the_drive_kind_closure_is_never_consulted_for_a_share() {
        assert_eq!(
            recycle_bin_for("\\\\fs01\\eng\\a.txt", |_| panic!("must not be called")),
            RecycleBin::Absent
        );
        assert_eq!(
            recycle_bin_for("\\\\?\\UNC\\fs01\\eng\\a.txt", |_| panic!(
                "must not be called"
            )),
            RecycleBin::Absent
        );
    }
}
