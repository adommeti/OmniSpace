//! Reparse-point tags and traversal policy (PRD FR-303, ARCHITECTURE.md §14).
//!
//! Tag values are the documented constants from `winnt.h`/`ntifs.h`
//! ("Reparse Point Tags", Microsoft Learn). They are declared locally rather
//! than pulled from `windows::Win32::System::SystemServices` to keep the
//! Windows feature surface (and compile time) small; the values are stable
//! ABI.

use crate::domain::ReparsePolicy;

/// NTFS junction / volume mount point.
pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
/// Symbolic link (file or directory).
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
/// Windows Overlay Filter (compact.exe / system compression) — data, not a link.
pub const IO_REPARSE_TAG_WOF: u32 = 0x8000_0017;
/// Data deduplication placeholder — data, not a link.
pub const IO_REPARSE_TAG_DEDUP: u32 = 0x8000_0013;
/// WSL symbolic link.
pub const IO_REPARSE_TAG_LX_SYMLINK: u32 = 0xA000_001D;
/// Bit set on tags whose target is a *name surrogate* (i.e. behaves like a
/// link). This is Microsoft's `IsReparseTagNameSurrogate(tag)` test.
const REPARSE_TAG_NAME_SURROGATE_BIT: u32 = 0x2000_0000;

/// Coarse classification of a reparse tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReparseKind {
    MountPoint,
    Symlink,
    /// Any other name-surrogate tag (WSL symlink, third-party filters, …).
    OtherLink,
    /// Non-link reparse data (WOF, dedup, cloud placeholders, …).
    Data,
}

impl ReparseKind {
    pub fn from_tag(tag: u32) -> Self {
        match tag {
            IO_REPARSE_TAG_MOUNT_POINT => ReparseKind::MountPoint,
            IO_REPARSE_TAG_SYMLINK => ReparseKind::Symlink,
            _ if is_link_tag(tag) => ReparseKind::OtherLink,
            _ => ReparseKind::Data,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ReparseKind::MountPoint => "mount point / junction",
            ReparseKind::Symlink => "symbolic link",
            ReparseKind::OtherLink => "link (other reparse tag)",
            ReparseKind::Data => "reparse data",
        }
    }
}

/// `true` when the tag denotes a link-like object (name surrogate).
pub fn is_link_tag(tag: u32) -> bool {
    tag & REPARSE_TAG_NAME_SURROGATE_BIT != 0
}

/// Whether the enumerator may descend into a *directory* reparse point.
///
/// * `Never` (default): record only.
/// * `MountPointsOnly`: junctions / volume mount points.
/// * `Always`: junctions and directory symbolic links. Unknown/third-party
///   surrogate tags are never followed — their targets cannot be reasoned
///   about safely.
pub fn may_descend(policy: ReparsePolicy, kind: ReparseKind) -> bool {
    match policy {
        ReparsePolicy::Never => false,
        ReparsePolicy::MountPointsOnly => kind == ReparseKind::MountPoint,
        ReparsePolicy::Always => matches!(kind, ReparseKind::MountPoint | ReparseKind::Symlink),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_known_tags() {
        assert_eq!(
            ReparseKind::from_tag(IO_REPARSE_TAG_MOUNT_POINT),
            ReparseKind::MountPoint
        );
        assert_eq!(
            ReparseKind::from_tag(IO_REPARSE_TAG_SYMLINK),
            ReparseKind::Symlink
        );
        assert_eq!(
            ReparseKind::from_tag(IO_REPARSE_TAG_LX_SYMLINK),
            ReparseKind::OtherLink
        );
        assert_eq!(ReparseKind::from_tag(IO_REPARSE_TAG_WOF), ReparseKind::Data);
        assert_eq!(
            ReparseKind::from_tag(IO_REPARSE_TAG_DEDUP),
            ReparseKind::Data
        );
        assert!(!is_link_tag(0x9000_001A)); // cloud placeholder family
    }

    #[test]
    fn default_policy_never_descends() {
        for kind in [
            ReparseKind::MountPoint,
            ReparseKind::Symlink,
            ReparseKind::OtherLink,
            ReparseKind::Data,
        ] {
            assert!(!may_descend(ReparsePolicy::Never, kind));
        }
        assert!(may_descend(
            ReparsePolicy::MountPointsOnly,
            ReparseKind::MountPoint
        ));
        assert!(!may_descend(
            ReparsePolicy::MountPointsOnly,
            ReparseKind::Symlink
        ));
        assert!(may_descend(ReparsePolicy::Always, ReparseKind::Symlink));
        assert!(!may_descend(ReparsePolicy::Always, ReparseKind::OtherLink));
        assert!(!may_descend(ReparsePolicy::Always, ReparseKind::Data));
    }
}
