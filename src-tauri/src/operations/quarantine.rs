//! Configurable SMB quarantine (ARCHITECTURE.md §16, PRD FR-905).
//!
//! Network shares have no Recycle Bin. Rather than telling the user a network
//! delete is recoverable — it is not — OmniSpace moves the object into a
//! quarantine folder, preferably on the same share, where it keeps its
//! relative path and can be restored by hand.
//!
//! Quarantine is a Move. If it cannot run, the operation stops. It never
//! becomes a delete (SECURITY_AND_PRIVACY.md §6).

use std::path::{Path, PathBuf};

use super::plan::{sanitise_relative, utc_date};

/// Folder name used under a share when the user has not configured a root.
pub const DEFAULT_QUARANTINE_DIR: &str = ".omnispace-quarantine";

/// Where one item goes: `{root}/{YYYY-MM-DD}/{relative path under its scan
/// root}`. The date groups a session's quarantine; the relative path is what
/// makes a restore possible.
pub fn destination_for(root: &str, relative: &str, name: &str, now_ms: i64) -> PathBuf {
    let mut path = PathBuf::from(root);
    path.push(utc_date(now_ms));
    let relative = sanitise_relative(relative);
    if relative.is_empty() {
        path.push(name);
    } else {
        for part in relative.split('/') {
            path.push(part);
        }
    }
    path
}

/// `\\server\share\rest` → `\\server\share`. `None` for anything that is not
/// a UNC path.
pub fn share_of(path: &str) -> Option<String> {
    let rest = path.strip_prefix("\\\\?\\UNC\\").or_else(|| {
        path.strip_prefix("\\\\")
            .filter(|r| !r.starts_with('?') && !r.starts_with('.'))
    })?;
    let mut parts = rest.split('\\').filter(|p| !p.is_empty());
    let server = parts.next()?;
    let share = parts.next()?;
    Some(format!("\\\\{server}\\{share}").to_lowercase())
}

/// Whether the quarantine root sits on the same share as the source. Preferred
/// because a same-share move is a rename on the server rather than a copy of
/// every byte across the network — and because it cannot half-succeed.
pub fn same_share(source: &str, quarantine_root: &str) -> bool {
    match (share_of(source), share_of(quarantine_root)) {
        (Some(a), Some(b)) => a == b,
        // Two local paths on the same volume are the local equivalent.
        (None, None) => volume_of(source) == volume_of(quarantine_root),
        _ => false,
    }
}

fn volume_of(path: &str) -> Option<String> {
    let trimmed = path.strip_prefix("\\\\?\\").unwrap_or(path);
    let mut chars = trimmed.chars();
    let drive = chars.next()?;
    if chars.next() == Some(':') {
        Some(drive.to_ascii_lowercase().to_string())
    } else {
        // POSIX test trees have no volume letter; treat them as one volume so
        // the "same share" preference does not fire spuriously.
        Some(String::from("/"))
    }
}

/// Default root for a target: `<share or drive root>\.omnispace-quarantine`.
/// Offered as a suggestion; the user configures the real one.
pub fn suggested_root(source_root: &str) -> String {
    let base = share_of(source_root)
        .or_else(|| volume_of(source_root).map(|v| format!("{}:\\", v.to_uppercase())))
        .unwrap_or_else(|| source_root.to_string());
    let base = base.trim_end_matches('\\');
    format!("{base}\\{DEFAULT_QUARANTINE_DIR}")
}

/// Is `path` inside the quarantine root? Quarantining something already in
/// quarantine is a no-op the preview should catch rather than nest.
pub fn is_inside(root: &str, path: &Path) -> bool {
    super::fsops::is_same_or_inside(Path::new(root), path)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    // 2026-08-16T00:00:00Z
    const NOW: i64 = 1_786_838_400_000;

    #[test]
    fn the_relative_path_survives_the_move() {
        let dest = destination_for(
            "\\\\srv\\share\\.omnispace-quarantine",
            "projects\\old\\report.txt",
            "report.txt",
            NOW,
        );
        let text = dest.to_string_lossy().replace('/', "\\");
        assert!(text.starts_with("\\\\srv\\share\\.omnispace-quarantine\\2026-08-16\\"));
        assert!(text.ends_with("projects\\old\\report.txt"), "{text}");
    }

    #[test]
    fn an_item_at_the_scan_root_still_gets_a_name() {
        let dest = destination_for("D:\\q", "", "loose.txt", NOW);
        assert!(dest.to_string_lossy().ends_with("loose.txt"));
    }

    #[test]
    fn traversal_in_a_relative_path_cannot_climb_out() {
        let dest = destination_for("D:\\q", "..\\..\\etc\\passwd", "passwd", NOW);
        let text = dest.to_string_lossy().replace('/', "\\");
        assert!(!text.contains(".."), "{text}");
        assert!(text.ends_with("etc\\passwd"), "{text}");
    }

    #[test]
    fn shares_are_compared_case_insensitively() {
        assert_eq!(
            share_of("\\\\FS01\\Eng\\projects\\a.txt").as_deref(),
            Some("\\\\fs01\\eng")
        );
        assert_eq!(
            share_of("\\\\?\\UNC\\fs01\\eng\\a.txt").as_deref(),
            Some("\\\\fs01\\eng")
        );
        assert_eq!(share_of("C:\\data\\a.txt"), None);
        assert!(same_share(
            "\\\\fs01\\eng\\a.txt",
            "\\\\FS01\\ENG\\.omnispace-quarantine"
        ));
        assert!(!same_share(
            "\\\\fs01\\eng\\a.txt",
            "\\\\fs02\\eng\\.omnispace-quarantine"
        ));
        assert!(!same_share("\\\\fs01\\eng\\a.txt", "D:\\quarantine"));
    }

    #[test]
    fn something_already_in_quarantine_is_inside() {
        assert!(is_inside(
            "/srv/q",
            Path::new("/srv/q/2026-08-16/projects/a.txt")
        ));
        assert!(is_inside("/srv/q", Path::new("/srv/q")));
        assert!(!is_inside("/srv/q", Path::new("/srv/qq/a.txt")));
        assert!(!is_inside("/srv/q", Path::new("/srv/a.txt")));
        if cfg!(windows) {
            assert!(is_inside("D:\\q", Path::new("d:/Q/2026-08-16/a.txt")));
        }
    }

    #[test]
    fn the_suggested_root_stays_on_the_share() {
        assert_eq!(
            suggested_root("\\\\fs01\\eng\\projects"),
            "\\\\fs01\\eng\\.omnispace-quarantine"
        );
        assert_eq!(
            suggested_root("D:\\data\\projects"),
            "D:\\.omnispace-quarantine"
        );
    }
}
