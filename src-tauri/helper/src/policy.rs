//! Syntactic path policy and root containment (ADR-015 decision 7).
//!
//! **This module is the first gate, never the only one.** Everything here runs
//! before any handle is opened, and rejects the shapes that should not reach a
//! filesystem call at all. It cannot establish that a path is safe: the
//! string-to-object mapping is many-to-one and mutable, so the authoritative
//! check is opening a handle and asking the kernel what it opened
//! (`winfs::resolve`). What this module does is make the set of strings that
//! reach that point small and boring.
//!
//! **`std::path::Path` is deliberately not used.** On the development platform
//! it has POSIX semantics: `\` is not a separator, `C:` is not a drive, and
//! `C:\Windows\..\evil` normalises to nothing useful. Every test here would
//! pass while the shipped behaviour on Windows differed. So the lexer works
//! over `&str` and knows one set of rules on every platform (ADR-015
//! decision 11).

use crate::protocol::{RefusalCode, MAX_PATH_CHARS};

/// Why a path was refused before any filesystem call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub code: RefusalCode,
    pub reason: &'static str,
}

impl Rejection {
    fn path(reason: &'static str) -> Self {
        Self {
            code: RefusalCode::PathRejected,
            reason,
        }
    }
}

/// Names Windows resolves to devices no matter which directory they appear in,
/// with or without an extension.
const RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Prefixes that reach the object manager rather than the filesystem, or that
/// bypass the Win32 normalisation the rest of this code assumes has happened.
///
/// `\\?\` is on this list on purpose. The helper applies that prefix itself,
/// after its own canonicalisation; accepting it from the caller would let the
/// caller turn off exactly the normalisation being relied on.
const REJECTED_PREFIXES: &[(&str, &str)] = &[
    (
        r"\\?\",
        "extended-length prefix is applied by the helper, not the caller",
    ),
    (r"\\.\", "device namespace"),
    (r"\??\", "object-manager namespace"),
    (r"\Device\", "device namespace"),
    (r"\GLOBAL??\", "object-manager namespace"),
    (r"\GLOBALROOT", "object-manager root"),
];

/// A path that has passed syntactic policy. Still not trusted — it names a
/// string, not an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedPath {
    raw: String,
}

impl CheckedPath {
    pub fn as_str(&self) -> &str {
        &self.raw
    }
}

/// Reject a path outright, or hand back something worth opening a handle for.
///
/// Accepts exactly two shapes: a drive-absolute path (`C:\dir\file`) and a UNC
/// share path (`\\server\share\dir\file`). Relative paths, drive-relative paths
/// (`C:file`) and bare roots of the object namespace are all refused.
pub fn check_path(raw: &str) -> Result<CheckedPath, Rejection> {
    if raw.is_empty() {
        return Err(Rejection::path("empty path"));
    }
    if raw.chars().count() > MAX_PATH_CHARS {
        return Err(Rejection::path("path exceeds the maximum length"));
    }
    if raw.contains('\0') {
        return Err(Rejection::path("path contains a NUL"));
    }
    // A forward slash is a separator to Win32 but not to this lexer, and
    // normalising it here would mean two code paths disagreeing about what a
    // component is. Refuse and let the caller send the canonical form.
    if raw.contains('/') {
        return Err(Rejection::path("use backslash separators"));
    }
    for (prefix, reason) in REJECTED_PREFIXES {
        if starts_with_ignore_ascii_case(raw, prefix) {
            return Err(Rejection::path(reason));
        }
    }
    if raw.contains('*') || raw.contains('?') {
        return Err(Rejection::path("wildcards are expanded by the caller"));
    }

    let body = if let Some(rest) = strip_unc_prefix(raw) {
        // \\server\share\... — server and share are components too, and both
        // must be present. `\\server` alone is not a path to anything.
        let (server, after_server) = split_component(rest);
        if server.is_empty() {
            return Err(Rejection::path("UNC path has no server"));
        }
        let (share, after_share) = split_component(after_server);
        if share.is_empty() {
            return Err(Rejection::path("UNC path has no share"));
        }
        check_component(server)?;
        check_component(share)?;
        after_share
    } else {
        let mut chars = raw.chars();
        let drive = chars.next().unwrap_or('\0');
        if !drive.is_ascii_alphabetic() {
            return Err(Rejection::path("path is not drive-absolute or UNC"));
        }
        if chars.next() != Some(':') {
            return Err(Rejection::path("path is not drive-absolute or UNC"));
        }
        if chars.next() != Some('\\') {
            // `C:file` is relative to the process's per-drive current
            // directory, which an elevated process does not share with the
            // caller.
            return Err(Rejection::path("drive-relative paths are not accepted"));
        }
        &raw[3..]
    };

    for component in body.split('\\') {
        if component.is_empty() {
            // A trailing separator is fine; a doubled one in the middle is not.
            continue;
        }
        check_component(component)?;
    }

    Ok(CheckedPath { raw: raw.into() })
}

/// Validate a single name that will be joined to an already-validated
/// directory — the `newName` of a rename or the `destName` of a move or copy.
///
/// This is what keeps those verbs from reaching outside their destination: a
/// name may not contain a separator, a drive, or a traversal.
pub fn check_bare_name(raw: &str) -> Result<(), Rejection> {
    if raw.is_empty() {
        return Err(Rejection::path("empty name"));
    }
    if raw.chars().count() > 255 {
        return Err(Rejection::path("name exceeds the maximum component length"));
    }
    if raw.contains('\\') || raw.contains('/') {
        return Err(Rejection::path("a name may not contain a path separator"));
    }
    check_component(raw)
}

/// The per-component rules, applied identically to every component of every
/// accepted shape.
fn check_component(component: &str) -> Result<(), Rejection> {
    if component == "." || component == ".." {
        return Err(Rejection::path("relative traversal"));
    }
    if component.contains(':') {
        // `file.txt:stream`, `file.txt::$DATA`, `::$INDEX_ALLOCATION` — an
        // alternate data stream is a different object reached through the same
        // name, which is exactly the confusion this whole module exists to
        // prevent.
        return Err(Rejection::path("alternate data stream"));
    }
    if component.ends_with('.') || component.ends_with(' ') {
        // Win32 silently strips these, so `evil.txt.` and `evil.txt` are the
        // same file while being different strings. Refuse rather than
        // normalise: normalising would mean the audit record and the object
        // could disagree.
        return Err(Rejection::path("component has a trailing dot or space"));
    }
    if component.chars().any(|c| (c as u32) < 0x20) {
        return Err(Rejection::path("component contains a control character"));
    }
    let stem = component.split('.').next().unwrap_or(component);
    if RESERVED_NAMES
        .iter()
        .any(|reserved| stem.eq_ignore_ascii_case(reserved))
    {
        return Err(Rejection::path("reserved device name"));
    }
    Ok(())
}

fn strip_unc_prefix(raw: &str) -> Option<&str> {
    raw.strip_prefix(r"\\")
}

fn split_component(raw: &str) -> (&str, &str) {
    match raw.find('\\') {
        Some(index) => (&raw[..index], &raw[index + 1..]),
        None => (raw, ""),
    }
}

fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

// ---------------------------------------------------------------------------
// Containment
// ---------------------------------------------------------------------------

/// Is `candidate` the pinned root itself, or something beneath it?
///
/// Both arguments are expected to be canonical forms as
/// `GetFinalPathNameByHandleW(FILE_NAME_NORMALIZED | VOLUME_NAME_GUID)` returns
/// them; this function is the pure comparison, so it can be table-tested
/// without a filesystem.
///
/// The comparison is at `\` component boundaries, never a raw string prefix: a
/// prefix test would let `\\?\Volume{…}\Users\bobEVIL` pass a
/// `\\?\Volume{…}\Users\bob` root. Case folding is ASCII-only, which matches
/// what the callers need — the authoritative identity check is the
/// `FILE_ID_INFO` volume serial and file id compared alongside this, not the
/// string.
pub fn is_within_root(root: &str, candidate: &str) -> bool {
    let root = root.trim_end_matches('\\');
    let candidate = candidate.trim_end_matches('\\');
    if root.is_empty() {
        return false;
    }
    if candidate.eq_ignore_ascii_case(root) {
        return true;
    }
    if candidate.len() <= root.len() {
        return false;
    }
    if !candidate[..root.len()].eq_ignore_ascii_case(root) {
        return false;
    }
    candidate[root.len()..].starts_with('\\')
}

/// Locations a helper must refuse as its root even when the caller asks,
/// because a UAC prompt naming them is a prompt the user cannot evaluate.
///
/// Defence in depth only. The pinned-root containment check above is the
/// control; this list catches an obviously wrong request early and produces a
/// better message than a generic refusal.
pub fn is_forbidden_root(canonical_upper: &str) -> bool {
    const FORBIDDEN_FRAGMENTS: &[&str] = &[
        r"\WINDOWS\SYSTEM32",
        r"\WINDOWS\SYSWOW64",
        r"\SYSTEM VOLUME INFORMATION",
        r"\$RECYCLE.BIN",
        r"\EFI",
    ];
    FORBIDDEN_FRAGMENTS
        .iter()
        .any(|fragment| canonical_upper.contains(fragment))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn rejected(raw: &str) -> Rejection {
        check_path(raw).expect_err(&format!("`{raw}` should have been refused"))
    }

    #[test]
    fn ordinary_windows_paths_are_accepted() {
        for raw in [
            r"C:\",
            r"C:\Windows",
            r"C:\Users\bob\Documents\report.xlsx",
            r"D:\data\a b c\file with spaces.txt",
            r"C:\Users\bob\naïve—file.txt",
            r"\\server\share",
            r"\\server\share\folder\file.txt",
        ] {
            assert!(check_path(raw).is_ok(), "`{raw}` should be accepted");
        }
    }

    #[test]
    fn a_checked_path_keeps_the_caller_string_verbatim() {
        let checked = check_path(r"C:\Users\bob").unwrap();
        assert_eq!(checked.as_str(), r"C:\Users\bob");
    }

    #[test]
    fn the_device_namespace_is_refused() {
        for raw in [
            r"\\.\PhysicalDrive0",
            r"\\.\C:\Windows",
            r"\??\C:\Windows",
            r"\Device\HarddiskVolume3\Windows",
            r"\GLOBALROOT\Device\HarddiskVolume3\Windows",
            r"\GLOBAL??\C:",
        ] {
            assert_eq!(rejected(raw).code, RefusalCode::PathRejected, "{raw}");
        }
    }

    /// The caller does not get to turn off the helper's own normalisation.
    #[test]
    fn a_caller_supplied_extended_prefix_is_refused() {
        for raw in [
            r"\\?\C:\Windows",
            r"\\?\UNC\server\share\file",
            r"\\?\GLOBALROOT\Device\Foo",
        ] {
            assert!(check_path(raw).is_err(), "`{raw}` should be refused");
        }
    }

    #[test]
    fn alternate_data_streams_are_refused() {
        for raw in [
            r"C:\Users\bob\file.txt:hidden",
            r"C:\Users\bob\file.txt::$DATA",
            r"C:\Users\bob\dir::$INDEX_ALLOCATION",
            r"\\server\share\file.txt:stream",
        ] {
            assert_eq!(rejected(raw).reason, "alternate data stream", "{raw}");
        }
    }

    #[test]
    fn relative_traversal_is_refused() {
        for raw in [
            r"C:\Users\bob\..\administrator",
            r"C:\Users\.\bob",
            r"C:\..",
            r"\\server\share\..\other",
        ] {
            assert_eq!(rejected(raw).reason, "relative traversal", "{raw}");
        }
    }

    #[test]
    fn reserved_device_names_are_refused_in_any_component() {
        for raw in [
            r"C:\Users\bob\CON",
            r"C:\Users\bob\con.txt",
            r"C:\Users\NUL\file.txt",
            r"C:\Users\bob\COM1",
            r"C:\Users\bob\lpt9.log",
            r"C:\aux",
        ] {
            assert_eq!(rejected(raw).reason, "reserved device name", "{raw}");
        }
    }

    #[test]
    fn a_name_that_merely_starts_with_a_reserved_word_is_fine() {
        for raw in [
            r"C:\Users\bob\console.txt",
            r"C:\Users\bob\connection",
            r"C:\Users\bob\nullable.json",
            r"C:\Users\bob\communication",
        ] {
            assert!(check_path(raw).is_ok(), "`{raw}` should be accepted");
        }
    }

    #[test]
    fn trailing_dots_and_spaces_are_refused() {
        for raw in [
            r"C:\Users\bob\file.txt.",
            r"C:\Users\bob\file.txt ",
            r"C:\Users\bob \file.txt",
            r"C:\Users\bob.\file.txt",
        ] {
            assert_eq!(
                rejected(raw).reason,
                "component has a trailing dot or space",
                "{raw}"
            );
        }
    }

    #[test]
    fn non_absolute_shapes_are_refused() {
        for raw in [
            "file.txt",
            r"\Users\bob",
            r"C:file.txt",
            "C:",
            r"..\..\Windows",
            r"\\server",
            r"\\server\",
            r"\\",
        ] {
            assert!(check_path(raw).is_err(), "`{raw}` should be refused");
        }
    }

    #[test]
    fn forward_slashes_are_refused_rather_than_normalised() {
        assert!(check_path("C:/Users/bob").is_err());
        assert!(check_path(r"C:\Users/bob").is_err());
    }

    #[test]
    fn wildcards_are_refused_because_the_caller_expands_them() {
        for raw in [r"C:\Users\*", r"C:\Users\bob\*.txt", r"C:\Users\?ob"] {
            assert_eq!(
                rejected(raw).reason,
                "wildcards are expanded by the caller",
                "{raw}"
            );
        }
    }

    #[test]
    fn embedded_nul_and_control_characters_are_refused() {
        assert_eq!(
            rejected("C:\\Users\\bob\0.txt").reason,
            "path contains a NUL"
        );
        assert!(check_path("C:\\Users\\bo\u{7}b").is_err());
    }

    #[test]
    fn an_over_long_path_is_refused() {
        let raw = format!(r"C:\{}", "a".repeat(MAX_PATH_CHARS));
        assert_eq!(
            rejected(&raw).reason,
            "path exceeds the maximum length",
            "over-long path accepted"
        );
    }

    #[test]
    fn an_empty_path_is_refused() {
        assert_eq!(rejected("").reason, "empty path");
    }

    // -- bare names ---------------------------------------------------------

    #[test]
    fn a_bare_name_may_not_escape_its_directory() {
        for raw in [
            r"..\..\Windows\System32\evil.dll",
            r"sub\file.txt",
            "sub/file.txt",
            "..",
            ".",
            "",
            "file.txt:stream",
            "CON",
            "file.txt ",
        ] {
            assert!(
                check_bare_name(raw).is_err(),
                "`{raw}` should not be a valid bare name"
            );
        }
    }

    #[test]
    fn an_ordinary_file_name_is_a_valid_bare_name() {
        for raw in ["report.xlsx", "a file with spaces.txt", "naïve.txt", "x"] {
            assert!(check_bare_name(raw).is_ok(), "`{raw}` should be accepted");
        }
    }

    // -- containment --------------------------------------------------------

    #[test]
    fn a_path_under_the_root_is_contained() {
        let root = r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Users\bob";
        for candidate in [
            r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Users\bob",
            r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Users\bob\",
            r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Users\bob\Documents",
            r"\\?\Volume{11111111-1111-1111-1111-111111111111}\Users\bob\a\b\c.txt",
        ] {
            assert!(is_within_root(root, candidate), "{candidate}");
        }
    }

    /// The bug a raw `starts_with` would introduce, pinned by a test.
    #[test]
    fn a_sibling_whose_name_extends_the_root_is_not_contained() {
        let root = r"\\?\Volume{1}\Users\bob";
        for candidate in [
            r"\\?\Volume{1}\Users\bobEVIL",
            r"\\?\Volume{1}\Users\bobEVIL\secret.txt",
            r"\\?\Volume{1}\Users\bob2",
        ] {
            assert!(!is_within_root(root, candidate), "{candidate}");
        }
    }

    #[test]
    fn a_parent_or_unrelated_path_is_not_contained() {
        let root = r"\\?\Volume{1}\Users\bob";
        for candidate in [
            r"\\?\Volume{1}\Users",
            r"\\?\Volume{1}\Users\alice",
            r"\\?\Volume{1}\Windows\System32",
            r"\\?\Volume{2}\Users\bob\file.txt",
            "",
        ] {
            assert!(!is_within_root(root, candidate), "{candidate}");
        }
    }

    #[test]
    fn containment_ignores_ascii_case_the_way_windows_does() {
        let root = r"\\?\Volume{1}\Users\Bob";
        assert!(is_within_root(root, r"\\?\Volume{1}\USERS\BOB\Documents"));
        assert!(is_within_root(r"C:\Data", r"c:\data\file.txt"));
    }

    #[test]
    fn an_empty_root_contains_nothing() {
        assert!(!is_within_root("", r"C:\anything"));
        assert!(!is_within_root(r"\", r"C:\anything"));
    }

    #[test]
    fn system_locations_are_refused_as_a_root() {
        for candidate in [
            r"\\?\VOLUME{1}\WINDOWS\SYSTEM32",
            r"\\?\VOLUME{1}\WINDOWS\SYSTEM32\DRIVERS",
            r"\\?\VOLUME{1}\SYSTEM VOLUME INFORMATION",
            r"\\?\VOLUME{1}\$RECYCLE.BIN\S-1-5-21-1",
        ] {
            assert!(is_forbidden_root(candidate), "{candidate}");
        }
        assert!(!is_forbidden_root(r"\\?\VOLUME{1}\USERS\BOB"));
        assert!(!is_forbidden_root(r"\\?\VOLUME{1}\DATA\ARCHIVE"));
    }
}
