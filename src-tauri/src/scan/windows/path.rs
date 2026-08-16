//! Long-path-safe Windows path adapter (PRD "Path requirements").
//!
//! Two representations travel together through the enumerator:
//!
//! * the **internal path**: extended-length form (`\\?\C:\Data`,
//!   `\\?\UNC\server\share\dir`) held as UTF-16 so names with unpaired
//!   surrogates round-trip exactly to the next `FindFirstFileExW` call;
//! * the **display path**: what the user typed plus `\`-joined child names,
//!   never normalised (`D:\Data\Ünïcode\file.txt`).
//!
//! No `MAX_PATH` assumption anywhere; joins never use naive concatenation.

use std::fmt;

/// Extended-length prefix for local paths.
pub const EXTENDED_PREFIX: &str = "\\\\?\\";
/// Extended-length prefix for UNC paths.
pub const EXTENDED_UNC_PREFIX: &str = "\\\\?\\UNC\\";

const BACKSLASH: u16 = b'\\' as u16;
const STAR: u16 = b'*' as u16;

/// Internal (extended-length) path kept as UTF-16 code units, no terminator.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct WinPath {
    wide: Vec<u16>,
}

impl fmt::Debug for WinPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WinPath({:?})", self.to_string_lossy())
    }
}

impl WinPath {
    /// Build from an internal path string produced by
    /// [`crate::scan::api::internal_path_for`] (or any absolute Windows path;
    /// a missing `\\?\` prefix is added). A trailing separator is kept only
    /// for volume roots (`\\?\C:\`) and stripped elsewhere so joins are
    /// uniform.
    pub fn from_internal(internal: &str) -> Self {
        let mut s = if internal.starts_with(EXTENDED_PREFIX) {
            internal.to_string()
        } else if let Some(rest) = internal.strip_prefix("\\\\") {
            format!("{EXTENDED_UNC_PREFIX}{rest}")
        } else {
            format!("{EXTENDED_PREFIX}{internal}")
        };
        if s.len() > EXTENDED_PREFIX.len() + 3 && s.ends_with('\\') {
            s.pop();
        }
        Self {
            wide: s.encode_utf16().collect(),
        }
    }

    /// Wrap raw UTF-16 units (already extended-length, no terminator).
    pub fn from_wide(wide: Vec<u16>) -> Self {
        Self { wide }
    }

    pub fn as_wide(&self) -> &[u16] {
        &self.wide
    }

    /// Lossy UTF-8 view for logging/DB text; never used to re-open the path.
    pub fn to_string_lossy(&self) -> String {
        String::from_utf16_lossy(&self.wide)
    }

    fn ends_with_separator(&self) -> bool {
        self.wide.last() == Some(&BACKSLASH)
    }

    /// `\\?\C:\` + `Windows` → `\\?\C:\Windows`; `\\?\C:\Data` + `x` → `\\?\C:\Data\x`.
    pub fn join(&self, name: &[u16]) -> WinPath {
        let mut wide = Vec::with_capacity(self.wide.len() + 1 + name.len());
        wide.extend_from_slice(&self.wide);
        if !self.ends_with_separator() {
            wide.push(BACKSLASH);
        }
        wide.extend_from_slice(name);
        WinPath { wide }
    }

    /// NUL-terminated buffer for a Win32 call on the path itself.
    pub fn to_wide_z(&self) -> Vec<u16> {
        let mut v = Vec::with_capacity(self.wide.len() + 1);
        v.extend_from_slice(&self.wide);
        v.push(0);
        v
    }

    /// NUL-terminated `<path>\*` search pattern for `FindFirstFileExW`.
    pub fn search_pattern_z(&self) -> Vec<u16> {
        let mut v = Vec::with_capacity(self.wide.len() + 3);
        v.extend_from_slice(&self.wide);
        if !self.ends_with_separator() {
            v.push(BACKSLASH);
        }
        v.push(STAR);
        v.push(0);
        v
    }

    /// Case-folded string key for visited-set / cycle checks. Uses simple
    /// Unicode lowercasing which is a superset of NTFS's default upcase
    /// table for practical purposes; false positives only cause a link to be
    /// recorded but not followed, never a cycle.
    pub fn cycle_key(&self) -> String {
        let s = self.to_string_lossy();
        let s = s.strip_suffix('\\').unwrap_or(&s);
        s.to_lowercase()
    }
}

/// Join a child name onto a *display* path: `C:\` + `Windows` → `C:\Windows`,
/// `\\srv\share` + `x` → `\\srv\share\x`.
pub fn join_display(parent: &str, name: &str) -> String {
    if parent.ends_with('\\') {
        format!("{parent}{name}")
    } else {
        format!("{parent}\\{name}")
    }
}

/// `true` when `ancestor` equals or contains `descendant` (both cycle keys).
pub fn is_same_or_ancestor(ancestor: &str, descendant: &str) -> bool {
    if ancestor == descendant {
        return true;
    }
    match descendant.strip_prefix(ancestor) {
        Some(rest) => ancestor.ends_with('\\') || rest.starts_with('\\'),
        None => false,
    }
}

/// UTF-16 units up to (excluding) the first NUL.
pub fn wide_until_nul(buf: &[u16]) -> &[u16] {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    &buf[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn adds_prefix_and_normalises_trailing_separator() {
        assert_eq!(
            WinPath::from_internal("\\\\?\\D:\\Data\\").to_string_lossy(),
            "\\\\?\\D:\\Data"
        );
        assert_eq!(
            WinPath::from_internal("\\\\?\\C:\\").to_string_lossy(),
            "\\\\?\\C:\\"
        );
        assert_eq!(
            WinPath::from_internal("C:\\Users").to_string_lossy(),
            "\\\\?\\C:\\Users"
        );
        assert_eq!(
            WinPath::from_internal("\\\\fs01\\eng\\").to_string_lossy(),
            "\\\\?\\UNC\\fs01\\eng"
        );
    }

    #[test]
    fn joins_without_double_separators() {
        let root = WinPath::from_internal("\\\\?\\C:\\");
        assert_eq!(
            root.join(&w("Windows")).to_string_lossy(),
            "\\\\?\\C:\\Windows"
        );
        let dir = WinPath::from_internal("\\\\?\\C:\\Data");
        assert_eq!(
            dir.join(&w("ünï")).to_string_lossy(),
            "\\\\?\\C:\\Data\\ünï"
        );
        assert_eq!(join_display("C:\\", "Windows"), "C:\\Windows");
        assert_eq!(join_display("\\\\srv\\share", "x"), "\\\\srv\\share\\x");
    }

    #[test]
    fn search_pattern_and_z_buffers_are_nul_terminated() {
        let root = WinPath::from_internal("\\\\?\\C:\\");
        assert_eq!(root.search_pattern_z(), w("\\\\?\\C:\\*\0"));
        let dir = WinPath::from_internal("\\\\?\\C:\\Data");
        assert_eq!(dir.search_pattern_z(), w("\\\\?\\C:\\Data\\*\0"));
        assert_eq!(dir.to_wide_z(), w("\\\\?\\C:\\Data\0"));
    }

    #[test]
    fn preserves_unpaired_surrogates_in_wide_form() {
        let bad = vec![
            0x5C,
            0x5C,
            0x3F,
            0x5C,
            b'C' as u16,
            b':' as u16,
            0x5C,
            0xD800,
            b'x' as u16,
        ];
        let p = WinPath::from_wide(bad.clone());
        assert_eq!(p.as_wide(), &bad[..]);
        assert!(p.to_string_lossy().contains('\u{FFFD}'));
    }

    #[test]
    fn long_paths_are_not_truncated() {
        let mut p = WinPath::from_internal("\\\\?\\C:\\");
        for i in 0..40 {
            p = p.join(&w(&format!("segment-{i:02}-abcdefghij")));
        }
        assert!(p.as_wide().len() > 800);
        assert_eq!(p.search_pattern_z().len(), p.as_wide().len() + 3);
    }

    #[test]
    fn ancestor_check_is_component_aware() {
        assert!(is_same_or_ancestor("\\\\?\\c:\\a", "\\\\?\\c:\\a\\b"));
        assert!(is_same_or_ancestor("\\\\?\\c:\\a", "\\\\?\\c:\\a"));
        assert!(!is_same_or_ancestor("\\\\?\\c:\\a", "\\\\?\\c:\\ab"));
        assert!(!is_same_or_ancestor("\\\\?\\c:\\a\\b", "\\\\?\\c:\\a"));
        assert!(is_same_or_ancestor(
            WinPath::from_internal("\\\\?\\C:\\").cycle_key().as_str(),
            "\\\\?\\c:\\x"
        ));
        assert_eq!(wide_until_nul(&[65, 66, 0, 67]), &[65, 66]);
    }
}
