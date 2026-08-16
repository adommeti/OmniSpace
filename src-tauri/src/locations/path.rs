//! Windows path syntax parsing and classification.
//!
//! Mirrors `parseWindowsPath` / `validateExclusion` in
//! `src/lib/validation/paths.ts` exactly: same accepted shapes, same
//! rejection codes and message strings, same normalisation. Keep both in
//! sync — the frontend does its own immediate syntax check with the TS
//! version before ever calling the backend (UX_SPEC §5); this is the
//! backend's copy of that same judgement.
//!
//! Syntactic only. This never touches the filesystem and never asks for
//! credentials. In particular it does **not** decide [`TargetKind::MappedDrive`]:
//! a drive path always classifies as `LocalVolume`/`LocalFolder` here, because
//! telling a mapped drive apart from a local one requires the volume's drive
//! type, which only the caller can resolve via [`crate::locations::volumes`].

use crate::domain::TargetKind;
use crate::error::{AppError, AppResult};

/// Longest path accepted, matching `MAX_PATH_CHARS` in `paths.ts`. Counted in
/// `char`s, not bytes, to mirror JS string-length semantics.
const MAX_PATH_CHARS: usize = 32_000;

/// Syntactic parse result for a single location path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLocation {
    /// Normalised display form: drive letter uppercased, no `\\?\` prefix,
    /// no trailing separator except on a bare drive root (`C:\`).
    pub display_path: String,
    pub target_kind: TargetKind,
    /// Uppercase ASCII drive letter for drive paths; `None` for UNC.
    pub drive_letter: Option<char>,
    /// UNC server host, e.g. `fs01.corp.example`.
    pub server: Option<String>,
    /// UNC share name, e.g. `engineering` or `C$`.
    pub share: Option<String>,
    /// True when the UNC share ends with `$`.
    pub administrative_share: bool,
    /// Non-blocking notes for the UI.
    pub warnings: Vec<String>,
}

fn is_separator(c: char) -> bool {
    c == '\\' || c == '/'
}

/// Same character class as `INVALID_SEGMENT_CHARS` in `paths.ts`:
/// `< > : " | ? *` plus the C0 control range `U+0000..=U+001F`.
fn is_invalid_segment_char(c: char) -> bool {
    matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') || (c as u32) <= 0x1f
}

/// Split `rest` on runs of `\`/`/`, drop empty pieces, and validate each
/// segment the way `normaliseSegments` in `paths.ts` does: for each segment,
/// in order, reject a relative segment (`.`/`..`), then disallowed
/// characters, then a trailing space/period. The first offending segment (in
/// path order) determines the error.
fn normalise_segments(rest: Option<&str>) -> AppResult<Vec<String>> {
    let segments: Vec<String> = rest
        .unwrap_or("")
        .split(is_separator)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for segment in &segments {
        if segment == "." || segment == ".." {
            return Err(AppError::validation(
                "PATH_RELATIVE_SEGMENT",
                "Relative segments such as '.' or '..' are not allowed. Enter the full path.",
            ));
        }
        if segment.chars().any(is_invalid_segment_char) {
            return Err(AppError::validation(
                "PATH_INVALID_CHARS",
                "Path contains characters Windows does not allow in names: < > : \" | ? *",
            ));
        }
        if segment.ends_with(' ') || segment.ends_with('.') {
            return Err(AppError::validation(
                "PATH_TRAILING_SEPARATOR_CHARS",
                "Folder names cannot end with a space or a period on Windows.",
            ));
        }
    }
    Ok(segments)
}

/// Parse and classify a Windows location path. Syntactic parse only — never
/// touches the filesystem. See the module doc for why `MappedDrive` is never
/// returned here.
pub fn parse_location(raw: &str) -> AppResult<ParsedLocation> {
    let with_path = |err: AppError| err.with_path(raw);

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(with_path(AppError::validation(
            "PATH_EMPTY",
            "Enter a drive letter such as D:\\ or a UNC path such as \\\\server\\share.",
        )));
    }
    if trimmed.chars().count() > MAX_PATH_CHARS {
        return Err(with_path(AppError::validation(
            "PATH_TOO_LONG",
            "That path is longer than Windows allows.",
        )));
    }

    let chars: Vec<char> = trimmed.chars().collect();

    // `\\?\` or `\\.\` (or their `/` equivalents) extended-length prefix.
    if chars.len() >= 4
        && is_separator(chars[0])
        && is_separator(chars[1])
        && (chars[2] == '?' || chars[2] == '.')
        && is_separator(chars[3])
    {
        return Err(with_path(AppError::validation(
            "PATH_EXTENDED_PREFIX",
            "Enter the plain path without a \\\\?\\ or \\\\.\\ prefix; long-path handling is automatic.",
        )));
    }

    // Drive path: a single letter, `:`, then either nothing (bare `X:`) or one
    // separator followed by the rest. Anything else (e.g. `C:foo`, no
    // separator) is not a drive match and falls through to the relative
    // fallback below, same as `DRIVE_RE` failing to match in `paths.ts`.
    if chars.len() >= 2 && chars[0].is_ascii_alphabetic() && chars[1] == ':' {
        let is_bare_root = chars.len() == 2;
        let has_separator_rest = chars.len() > 2 && is_separator(chars[2]);
        if is_bare_root || has_separator_rest {
            let letter = chars[0].to_ascii_uppercase();
            let rest: Option<String> =
                has_separator_rest.then(|| chars[3..].iter().collect::<String>());
            let segments = normalise_segments(rest.as_deref()).map_err(with_path)?;
            let is_root = segments.is_empty();
            let display_path = if is_root {
                format!("{letter}:\\")
            } else {
                format!("{letter}:\\{}", segments.join("\\"))
            };
            // Never `MappedDrive`: that requires the volume's drive type,
            // which only the caller resolves (see module doc).
            return Ok(ParsedLocation {
                display_path,
                target_kind: if is_root {
                    TargetKind::LocalVolume
                } else {
                    TargetKind::LocalFolder
                },
                drive_letter: Some(letter),
                server: None,
                share: None,
                administrative_share: false,
                warnings: Vec::new(),
            });
        }
    }

    // UNC path: exactly two leading separators, then a server name (anything
    // up to the next separator, possibly empty), then optional separators
    // and the share/folders.
    if chars.len() >= 2 && is_separator(chars[0]) && is_separator(chars[1]) {
        let mut server_end = 2;
        while server_end < chars.len() && !is_separator(chars[server_end]) {
            server_end += 1;
        }
        let server: String = chars[2..server_end].iter().collect();

        let mut rest_start = server_end;
        while rest_start < chars.len() && is_separator(chars[rest_start]) {
            rest_start += 1;
        }
        let rest: Option<String> =
            (rest_start > server_end).then(|| chars[rest_start..].iter().collect::<String>());

        let segments = normalise_segments(rest.as_deref()).map_err(with_path)?;
        let mut segments_iter = segments.into_iter();
        let share = segments_iter.next();
        let folders: Vec<String> = segments_iter.collect();

        let share = match share {
            Some(share) if !server.is_empty() => share,
            _ => {
                return Err(with_path(AppError::validation(
                    "PATH_UNC_INCOMPLETE",
                    "A UNC path needs both a server and a share, for example \\\\server\\share.",
                )));
            }
        };
        if server.chars().any(is_invalid_segment_char) || server.chars().any(char::is_whitespace) {
            return Err(with_path(AppError::validation(
                "PATH_INVALID_CHARS",
                "The server name contains characters that are not allowed.",
            )));
        }

        let administrative_share = share.ends_with('$');
        let mut warnings = Vec::new();
        if administrative_share {
            warnings.push(
                "Administrative shares usually require an administrator token on the remote machine."
                    .to_string(),
            );
        }

        let mut display_segments = Vec::with_capacity(1 + folders.len());
        display_segments.push(share.clone());
        display_segments.extend(folders);
        let display_path = format!("\\\\{server}\\{}", display_segments.join("\\"));

        return Ok(ParsedLocation {
            display_path,
            target_kind: TargetKind::UncPath,
            drive_letter: None,
            server: Some(server),
            share: Some(share),
            administrative_share,
            warnings,
        });
    }

    Err(with_path(AppError::validation(
        "PATH_RELATIVE",
        "Enter an absolute path such as D:\\Data or \\\\server\\share.",
    )))
}

/// Same character class as `validateExclusion` in `paths.ts`: `< > " |` plus
/// the C0 control range. Deliberately narrower than
/// [`is_invalid_segment_char`] (no `:`, `?`, `*`) because exclusion patterns
/// may be globs.
fn is_invalid_exclusion_char(c: char) -> bool {
    matches!(c, '<' | '>' | '"' | '|') || (c as u32) <= 0x1f
}

/// Validate a single exclusion pattern (path prefix or glob). Returns the
/// trimmed pattern. Mirrors `validateExclusion` in `paths.ts`.
pub fn validate_exclusion(pattern: &str) -> AppResult<String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Err(AppError::validation(
            "INVALID_EXCLUSION",
            "Exclusion cannot be empty.",
        ));
    }
    if trimmed.chars().any(is_invalid_exclusion_char) {
        return Err(AppError::validation(
            "INVALID_EXCLUSION",
            "Exclusion contains characters Windows does not allow: < > \" |",
        ));
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn empty_path_rejected() {
        let err = parse_location("   ").unwrap_err();
        assert_eq!(err.code, "PATH_EMPTY");
        assert_eq!(err.path.as_deref(), Some("   "));
        assert_eq!(
            err.message,
            "Enter a drive letter such as D:\\ or a UNC path such as \\\\server\\share."
        );
    }

    #[test]
    fn too_long_path_rejected() {
        let path = format!("C:\\{}", "A".repeat(40_000));
        let err = parse_location(&path).unwrap_err();
        assert_eq!(err.code, "PATH_TOO_LONG");
        assert_eq!(err.path.as_deref(), Some(path.as_str()));
    }

    #[test]
    fn long_path_boundary_exactly_32000_is_ok() {
        let path = format!("C:\\{}", "A".repeat(32_000 - 3));
        assert_eq!(path.chars().count(), 32_000);
        assert!(parse_location(&path).is_ok());
    }

    #[test]
    fn long_path_boundary_32001_is_too_long() {
        let path = format!("C:\\{}", "A".repeat(32_001 - 3));
        assert_eq!(path.chars().count(), 32_001);
        let err = parse_location(&path).unwrap_err();
        assert_eq!(err.code, "PATH_TOO_LONG");
    }

    #[test]
    fn extended_prefix_rejected_with_exact_message() {
        let err = parse_location(r"\\?\C:\Data").unwrap_err();
        assert_eq!(err.code, "PATH_EXTENDED_PREFIX");
        assert_eq!(
            err.message,
            "Enter the plain path without a \\\\?\\ or \\\\.\\ prefix; long-path handling is automatic."
        );

        let err = parse_location(r"\\.\C:\Data").unwrap_err();
        assert_eq!(err.code, "PATH_EXTENDED_PREFIX");
    }

    #[test]
    fn relative_segment_rejected() {
        let err = parse_location(r"C:\Sub\..\Other").unwrap_err();
        assert_eq!(err.code, "PATH_RELATIVE_SEGMENT");
        assert_eq!(err.path.as_deref(), Some(r"C:\Sub\..\Other"));
    }

    #[test]
    fn invalid_chars_in_segment_rejected() {
        let err = parse_location(r"C:\Ba|d").unwrap_err();
        assert_eq!(err.code, "PATH_INVALID_CHARS");
        assert_eq!(
            err.message,
            "Path contains characters Windows does not allow in names: < > : \" | ? *"
        );
    }

    #[test]
    fn trailing_separator_chars_rejected() {
        let err = parse_location(r"C:\Trailing \Sub").unwrap_err();
        assert_eq!(err.code, "PATH_TRAILING_SEPARATOR_CHARS");

        let err = parse_location(r"C:\Trailing.\Sub").unwrap_err();
        assert_eq!(err.code, "PATH_TRAILING_SEPARATOR_CHARS");
    }

    #[test]
    fn unc_incomplete_rejected() {
        let err = parse_location(r"\\server").unwrap_err();
        assert_eq!(err.code, "PATH_UNC_INCOMPLETE");
        assert_eq!(
            err.message,
            "A UNC path needs both a server and a share, for example \\\\server\\share."
        );

        let err = parse_location(r"\\\share").unwrap_err();
        assert_eq!(err.code, "PATH_UNC_INCOMPLETE");
    }

    #[test]
    fn relative_path_rejected() {
        let err = parse_location("relative\\path").unwrap_err();
        assert_eq!(err.code, "PATH_RELATIVE");
        assert_eq!(
            err.message,
            "Enter an absolute path such as D:\\Data or \\\\server\\share."
        );

        // Drive letter with no separator before the rest: `DRIVE_RE` doesn't
        // match this shape in `paths.ts` either, so it falls to `RELATIVE`.
        let err = parse_location("C:foo").unwrap_err();
        assert_eq!(err.code, "PATH_RELATIVE");
    }

    #[test]
    fn drive_root_classifies_as_local_volume() {
        let parsed = parse_location("C:\\").unwrap();
        assert_eq!(parsed.display_path, "C:\\");
        assert_eq!(parsed.target_kind, TargetKind::LocalVolume);
        assert_eq!(parsed.drive_letter, Some('C'));
        assert!(parsed.warnings.is_empty());
    }

    #[test]
    fn drive_folder_classifies_as_local_folder() {
        let parsed = parse_location(r"D:\Data\Reports").unwrap();
        assert_eq!(parsed.display_path, r"D:\Data\Reports");
        assert_eq!(parsed.target_kind, TargetKind::LocalFolder);
        assert_eq!(parsed.drive_letter, Some('D'));
    }

    #[test]
    fn lowercase_drive_letter_is_uppercased() {
        let parsed = parse_location(r"d:\data").unwrap();
        assert_eq!(parsed.display_path, r"D:\data");
        assert_eq!(parsed.drive_letter, Some('D'));
    }

    #[test]
    fn forward_slashes_normalised_to_backslashes() {
        let parsed = parse_location("D:/Data/Reports").unwrap();
        assert_eq!(parsed.display_path, r"D:\Data\Reports");
        assert_eq!(parsed.target_kind, TargetKind::LocalFolder);

        let parsed = parse_location("//server/share/folder").unwrap();
        assert_eq!(parsed.display_path, r"\\server\share\folder");
    }

    #[test]
    fn unc_path_parses_server_and_share() {
        let parsed = parse_location(r"\\fs01.corp.example\engineering\builds").unwrap();
        assert_eq!(
            parsed.display_path,
            r"\\fs01.corp.example\engineering\builds"
        );
        assert_eq!(parsed.target_kind, TargetKind::UncPath);
        assert_eq!(parsed.drive_letter, None);
        assert_eq!(parsed.server.as_deref(), Some("fs01.corp.example"));
        assert_eq!(parsed.share.as_deref(), Some("engineering"));
        assert!(!parsed.administrative_share);
        assert!(parsed.warnings.is_empty());
    }

    #[test]
    fn administrative_share_flagged_with_warning() {
        let parsed = parse_location(r"\\server\C$").unwrap();
        assert_eq!(parsed.target_kind, TargetKind::UncPath);
        assert!(parsed.administrative_share);
        assert_eq!(parsed.share.as_deref(), Some("C$"));
        assert_eq!(
            parsed.warnings,
            vec![
                "Administrative shares usually require an administrator token on the remote machine."
                    .to_string()
            ]
        );
    }

    #[test]
    fn unc_server_with_invalid_chars_rejected() {
        let err = parse_location(r"\\ser ver\share").unwrap_err();
        assert_eq!(err.code, "PATH_INVALID_CHARS");
        assert_eq!(
            err.message,
            "The server name contains characters that are not allowed."
        );
    }

    #[test]
    fn validate_exclusion_accepts_trimmed_pattern() {
        let result = validate_exclusion("  *.tmp  ").unwrap();
        assert_eq!(result, "*.tmp");
    }

    #[test]
    fn validate_exclusion_rejects_empty() {
        let err = validate_exclusion("   ").unwrap_err();
        assert_eq!(err.code, "INVALID_EXCLUSION");
        assert_eq!(err.message, "Exclusion cannot be empty.");
    }

    #[test]
    fn validate_exclusion_rejects_invalid_chars() {
        let err = validate_exclusion(r#"bad|pattern"#).unwrap_err();
        assert_eq!(err.code, "INVALID_EXCLUSION");
        assert_eq!(
            err.message,
            "Exclusion contains characters Windows does not allow: < > \" |"
        );
    }
}
