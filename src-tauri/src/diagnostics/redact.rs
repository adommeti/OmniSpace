//! Redaction for the diagnostics export (PRD FR-1400; SECURITY_AND_PRIVACY.md
//! §115 "path when diagnostics policy permits", §128 "provide a privacy-aware
//! diagnostic export mode").
//!
//! ## What this is, and what it deliberately is not
//!
//! ADR-014 decision 5 refuses to rewrite path text in AI tool results: paths
//! are what navigation chips address, and silently altering what is on disk
//! violates the product's truthfulness principle. That decision is about
//! results shown to the user about the user's own machine.
//!
//! A diagnostics bundle is the opposite situation: an artifact that leaves the
//! machine and gets pasted into a ticket. So this module
//!
//! * never touches the in-app diagnostics screen -- only the exported file;
//! * never *mangles* a path. A path is either included verbatim (the caller
//!   asked for `includePaths`) or replaced wholesale by a token that is
//!   visibly a token (`<path:9f2c…>`). There is no third state where the text
//!   looks like a path but is not the path on disk, which is exactly what
//!   ADR-014 decision 5 forbids.
//!
//! ## The token
//!
//! `token = hex(sha256(salt ‖ domain ‖ normalised_path)[..8])`, where `salt` is
//! 32 fresh bytes per export that are **never written to the bundle**.
//! Therefore:
//!
//! * the same path yields the same token everywhere *inside one bundle*, so a
//!   reader can still say "these forty errors are all the same folder";
//! * two bundles never agree, so tokens cannot be joined across exports or
//!   across users;
//! * a recipient holding a candidate path cannot confirm it, because
//!   confirming it needs the salt, which they do not have.
//!
//! Normalisation folds `/` to `\`, lowercases and drops trailing separators,
//! so `C:\Data\` and `c:/data` are one token. On a case-sensitive filesystem
//! that can merge two genuinely different paths into one token -- an
//! over-correlation inside the bundle, never a disclosure.
//!
//! ## Two passes over free text
//!
//! `AppError::details` carries `err.to_string()` straight from rusqlite and
//! `std::io`, so paths turn up inside prose, not only in `path`-shaped fields.
//! Free text gets both, in this order:
//!
//! 1. a **pattern scan** for absolute paths: drive (`C:\…`), UNC
//!    (`\\server\share\…`), extended-length (`\\?\…`) and POSIX. It runs first
//!    because it sees the *whole* path including the leaf, where a sweep hit
//!    would stop at the longest ancestor it happened to know;
//! 2. a **known-path sweep** for anything the patterns could not see -- every
//!    value this same document filed under a path-shaped key, plus its
//!    ancestors, replaced longest-first and case-insensitively.
//!
//! The sweep matches ASCII-case-insensitively (byte lengths must be stable to
//! splice by index). A non-ASCII path quoted with different casing than the
//! structured field falls through to the pattern scan, which does not care
//! about case at all.

use std::collections::BTreeSet;
use std::fmt;

use serde_json::Value;
use sha2::{Digest, Sha256};

/// Replaces any value under a secret-shaped key, in **both** modes. Nothing in
/// this application puts a secret in a diagnostics payload -- `SecretString`
/// (`ai::provider`) makes that a type error -- so this is a tripwire for a
/// future field, not a load-bearing scrub.
pub const REDACTED: &str = "<redacted>";

/// Bytes of SHA-256 kept in a token. Eight (sixteen hex characters) puts the
/// birthday bound far past any bundle this application can produce.
const TOKEN_BYTES: usize = 8;

/// Ancestors shorter than this are not swept through free text: `C:\` matches
/// so much prose that replacing it wholesale is noise, and the pattern scan
/// covers a bare drive root anyway.
const MIN_SWEEP_LEN: usize = 6;

/// Upper bound on the sweep table, so a bundle carrying thousands of distinct
/// error paths cannot turn redaction into a quadratic blow-up.
const MAX_SWEEP_ENTRIES: usize = 512;

/// Deepest ancestor chain recorded per known path.
const MAX_ANCESTORS: usize = 32;

/// Termination guard for the sweep: a rewrite cannot reintroduce the string it
/// replaced, so this only ever bounds a pathological input.
const MAX_SWEEP_REPLACEMENTS: usize = 64;

// ---------------------------------------------------------------------------
// Salt
// ---------------------------------------------------------------------------

/// Per-export secret. Kept out of `Debug`/`Display` on the same reasoning as
/// `ai::provider::SecretString`: a salt that reaches a log line stops making
/// tokens unguessable.
#[derive(Clone, PartialEq, Eq)]
pub struct RedactionSalt([u8; 32]);

impl RedactionSalt {
    /// Fresh salt for one export.
    ///
    /// The entropy comes from `std::collections::hash_map::RandomState`, whose
    /// keys `std` seeds from the platform CSPRNG (`getrandom` on Linux,
    /// `BCryptGenRandom` on Windows, `arc4random` on macOS) -- the same source
    /// that makes `HashMap` collision-resistant. Hashing four distinct domain
    /// separators under one `RandomState` reads 256 bits out of that 128-bit
    /// key as a PRF, and the wall clock plus a live allocation address are
    /// mixed in so that two exports in the same process do not differ only by
    /// `RandomState`'s per-instance increment.
    ///
    /// This is deliberately not a new dependency: `getrandom` would be one
    /// line in `Cargo.toml`, but 128 bits of OS entropy is already reachable
    /// from `std` and a salt is only ever compared for equality, never
    /// published.
    pub fn random() -> Self {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        use std::time::{SystemTime, UNIX_EPOCH};

        let state = RandomState::new();
        let mut digest = Sha256::new();
        digest.update(b"omnispace.diagnostics.salt.v1");
        for domain in [
            b"omnispace-salt-0".as_slice(),
            b"omnispace-salt-1".as_slice(),
            b"omnispace-salt-2".as_slice(),
            b"omnispace-salt-3".as_slice(),
        ] {
            let mut hasher = state.build_hasher();
            hasher.write(domain);
            digest.update(hasher.finish().to_le_bytes());
        }
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        digest.update(nanos.to_le_bytes());
        // A live heap address: ASLR-dependent, and different between two
        // exports whose allocator state has moved on.
        let probe = Box::new(0u8);
        digest.update(std::ptr::from_ref(probe.as_ref()).addr().to_le_bytes());
        drop(probe);

        Self::from_digest(digest)
    }

    /// Deterministic salt. Tests use this to assert that identical salts agree
    /// and different salts do not; production always calls [`Self::random`].
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    fn from_digest(digest: Sha256) -> Self {
        let out = digest.finalize();
        let mut bytes = [0u8; 32];
        for (slot, byte) in bytes.iter_mut().zip(out.iter()) {
            *slot = *byte;
        }
        Self(bytes)
    }
}

impl fmt::Debug for RedactionSalt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RedactionSalt(<redacted>)")
    }
}

// ---------------------------------------------------------------------------
// Key classification
// ---------------------------------------------------------------------------

/// Keys whose value is a whole path. Plurals are listed too, because an array
/// hands its own key down to each element (see [`PathRedactor::scrub_at`]).
const PATH_KEYS: &[&str] = &[
    "path",
    "paths",
    "displaypath",
    "displaypaths",
    "internalpath",
    "currentpath",
    "rootpath",
    "rootdisplaypath",
    "sourcepath",
    "sourcepackage",
    // Not literally a path, but every `displayName` in this application is
    // derived from one ("Data (D:)", "\\\\server\\share"). In a redacted
    // bundle the leaf folder name is path information, so it tokenises too;
    // `scanId` stays intact and is what joins records together.
    "displayname",
    "deniedpath",
    "deniedpaths",
    "excludedpath",
    "excludedpaths",
    "exclusion",
    "exclusions",
    "destination",
    "destinationpath",
    "targetpath",
    "directory",
    "directories",
    "folder",
    "folders",
    "root",
    "roots",
    "filename",
    "filenames",
    "file",
    "files",
];

/// Keys that must never carry a value out of this process, in either mode.
const SECRET_KEYS: &[&str] = &[
    "apikey",
    "token",
    "accesstoken",
    "refreshtoken",
    "password",
    "passwd",
    "secret",
    "clientsecret",
    "authorization",
    "auth",
    "credential",
    "credentials",
    "bearer",
    "cookie",
    "sessionid",
    "privatekey",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyClass {
    /// The whole value is a path.
    Path,
    /// Never leaves, whatever the mode.
    Secret,
    /// Prose that may quote a path.
    Text,
}

/// `displayPath` / `display_path` / `Display-Path` all fold to `displaypath`.
fn fold_key(key: &str) -> String {
    key.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn classify(key: Option<&str>) -> KeyClass {
    let Some(key) = key else {
        return KeyClass::Text;
    };
    let folded = fold_key(key);
    if SECRET_KEYS.contains(&folded.as_str()) {
        return KeyClass::Secret;
    }
    if PATH_KEYS.contains(&folded.as_str()) {
        return KeyClass::Path;
    }
    KeyClass::Text
}

// ---------------------------------------------------------------------------
// Path normalisation and tokens
// ---------------------------------------------------------------------------

const HEX: &[u8; 16] = b"0123456789abcdef";

fn is_separator(ch: char) -> bool {
    ch == '\\' || ch == '/'
}

/// Case-folded, separator-folded form used as token input, so `C:\Data\` and
/// `c:/data` share a token.
fn normalize_path(raw: &str) -> String {
    let mut out: String = raw
        .chars()
        .map(|c| if c == '/' { '\\' } else { c })
        .flat_map(char::to_lowercase)
        .collect();
    while out.chars().count() > 1 && out.ends_with('\\') {
        out.pop();
    }
    out
}

// ---------------------------------------------------------------------------
// The redactor
// ---------------------------------------------------------------------------

/// Applies one export's redaction policy to a serialised document.
///
/// Construct with [`PathRedactor::redacting`] (paths become tokens) or
/// [`PathRedactor::verbatim`] (paths are kept exactly as they are on disk).
/// Both scrub secret-shaped keys.
pub struct PathRedactor {
    salt: RedactionSalt,
    include_paths: bool,
    /// Longest-first, lowercased. Built per document by [`Self::scrub`].
    sweep: Vec<String>,
}

impl PathRedactor {
    pub fn redacting(salt: RedactionSalt) -> Self {
        Self {
            salt,
            include_paths: false,
            sweep: Vec::new(),
        }
    }

    /// Paths verbatim, honouring ADR-014 decision 5: when the user asks for
    /// paths, they get the paths that are actually on disk, unaltered.
    pub fn verbatim() -> Self {
        Self {
            salt: RedactionSalt::from_bytes([0u8; 32]),
            include_paths: true,
            sweep: Vec::new(),
        }
    }

    pub fn include_paths(&self) -> bool {
        self.include_paths
    }

    /// Opaque, stable-within-this-export token for one path.
    pub fn token_for(&self, raw: &str) -> String {
        if raw.trim().is_empty() {
            return raw.to_string();
        }
        let mut digest = Sha256::new();
        digest.update(self.salt.0);
        digest.update(b"\x1fomnispace.diagnostics.path\x1f");
        digest.update(normalize_path(raw).as_bytes());
        let out = digest.finalize();
        let mut token = String::with_capacity(TOKEN_BYTES * 2 + 8);
        token.push_str("<path:");
        for byte in out.iter().take(TOKEN_BYTES) {
            token.push(HEX[usize::from(byte >> 4)] as char);
            token.push(HEX[usize::from(byte & 0x0f)] as char);
        }
        token.push('>');
        token
    }

    /// One whole-path value.
    pub fn path(&self, raw: &str) -> String {
        if self.include_paths {
            raw.to_string()
        } else {
            self.token_for(raw)
        }
    }

    /// One free-text value: pattern scan, then known-path sweep.
    pub fn text(&self, raw: &str) -> String {
        if self.include_paths {
            return raw.to_string();
        }
        self.sweep_known(&self.scan_patterns(raw))
    }

    /// Redact a whole serialised document in place.
    ///
    /// Two passes: the first learns which strings this document calls paths,
    /// the second rewrites. Free text is therefore redacted against the real
    /// paths in the same bundle, not only against what a pattern can spot.
    pub fn scrub(&mut self, value: &mut Value) {
        self.sweep = if self.include_paths {
            Vec::new()
        } else {
            build_sweep(value)
        };
        self.scrub_at(None, value);
    }

    fn scrub_at(&self, key: Option<&str>, value: &mut Value) {
        match value {
            Value::Object(map) => {
                for (child_key, child) in map.iter_mut() {
                    self.scrub_at(Some(child_key.as_str()), child);
                }
            }
            // Array elements inherit their array's key: the entries of
            // `deniedPaths: [...]` are paths.
            Value::Array(items) => {
                for item in items.iter_mut() {
                    self.scrub_at(key, item);
                }
            }
            Value::String(text) => {
                if let Some(next) = self.rewrite(key, text) {
                    *text = next;
                }
            }
            _ => {}
        }
    }

    fn rewrite(&self, key: Option<&str>, value: &str) -> Option<String> {
        match classify(key) {
            KeyClass::Secret => Some(REDACTED.to_string()),
            KeyClass::Path if !self.include_paths => Some(self.token_for(value)),
            KeyClass::Path => None,
            KeyClass::Text if !self.include_paths => {
                let next = self.text(value);
                (next != value).then_some(next)
            }
            KeyClass::Text => None,
        }
    }

    /// Replace occurrences of paths this document already declared. Longest
    /// first, so `C:\Data\Reports` wins over `C:\Data`.
    ///
    /// `to_ascii_lowercase` rather than `to_lowercase`: it is guaranteed
    /// byte-length preserving, so an index found in the folded copy is a valid
    /// index into the original. Every sweep entry contains a path separator
    /// (see [`build_sweep`]), and a token body is hex, so no entry can ever
    /// match inside a token this pass already wrote.
    fn sweep_known(&self, raw: &str) -> String {
        if self.sweep.is_empty() {
            return raw.to_string();
        }
        let mut current = raw.to_string();
        for known in &self.sweep {
            // One replacement per occurrence; each rewrite shortens or
            // lengthens the string but cannot reintroduce `known`, so this is
            // bounded by the number of occurrences.
            let mut guard = 0usize;
            while guard < MAX_SWEEP_REPLACEMENTS {
                guard += 1;
                let folded = current.to_ascii_lowercase();
                let Some(at) = folded.find(known.as_str()) else {
                    break;
                };
                let end = at + known.len();
                if !current.is_char_boundary(at) || !current.is_char_boundary(end) {
                    break;
                }
                let token = self.token_for(&current[at..end]);
                current.replace_range(at..end, &token);
            }
        }
        current
    }

    /// Replace anything that still *looks* like an absolute path.
    fn scan_patterns(&self, raw: &str) -> String {
        let chars: Vec<char> = raw.chars().collect();
        let mut out = String::with_capacity(raw.len());
        let mut i = 0usize;
        while i < chars.len() {
            if boundary_before(&chars, i) {
                if let Some(end) = path_span(&chars, i) {
                    let slice: String = chars[i..end].iter().collect();
                    out.push_str(&self.token_for(&slice));
                    i = end;
                    continue;
                }
            }
            out.push(chars[i]);
            i += 1;
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Sweep table
// ---------------------------------------------------------------------------

/// Every value this document filed under a path-shaped key, plus each of its
/// ancestors, lowercased and sorted longest-first.
fn build_sweep(value: &Value) -> Vec<String> {
    let mut known = BTreeSet::new();
    collect_paths(None, value, &mut known);

    let mut entries: Vec<String> = known
        .into_iter()
        // A separator is required so that no entry can match inside a
        // `<path:…>` token the pattern scan already wrote, and so that a bare
        // filename does not go hunting through unrelated prose.
        .filter(|p| p.chars().count() >= MIN_SWEEP_LEN && p.chars().any(is_separator))
        .collect();
    entries.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    entries.truncate(MAX_SWEEP_ENTRIES);
    entries
}

fn collect_paths(key: Option<&str>, value: &Value, into: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (child_key, child) in map {
                collect_paths(Some(child_key.as_str()), child, into);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_paths(key, item, into);
            }
        }
        Value::String(text) if classify(key) == KeyClass::Path && !text.trim().is_empty() => {
            for ancestor in ancestors_of(text) {
                into.insert(ancestor);
            }
        }
        _ => {}
    }
}

/// `C:\a\b\c` -> `c:\a\b\c`, `c:\a\b`, `c:\a`. ASCII-lowercased to match
/// [`PathRedactor::sweep_known`], which needs byte-stable folding.
fn ancestors_of(raw: &str) -> Vec<String> {
    let lowered = raw.to_ascii_lowercase();
    let trimmed = lowered.trim_end_matches(is_separator);
    let mut out = Vec::new();
    let mut end = trimmed.len();
    while end > 1 && out.len() < MAX_ANCESTORS {
        let candidate = &trimmed[..end];
        // A prefix with no separator left in it is a drive letter or a bare
        // share host, not something worth hunting for in prose.
        if !candidate.contains(is_separator) {
            break;
        }
        out.push(candidate.to_string());
        match candidate.rfind(is_separator) {
            Some(0) | None => break,
            Some(at) => end = at,
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Pattern scan
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PathKind {
    /// `\\server\share\…` and `\\?\C:\…`.
    Unc,
    /// `C:\…` / `C:/…`.
    Drive,
    /// `/usr/local/…`.
    Posix,
}

/// A path may start here only at a word boundary, so the `/` in `and/or` and
/// the `D:` in `Data (D:)` are left alone.
fn boundary_before(chars: &[char], i: usize) -> bool {
    match i.checked_sub(1).and_then(|prev| chars.get(prev)) {
        None => true,
        Some(prev) => !prev.is_alphanumeric(),
    }
}

/// Characters that cannot appear in a Windows path and reliably end one in
/// prose. Whitespace is handled separately, because `C:\Program Files\App` is
/// one path and `C:\Data because it failed` is not.
fn is_hard_terminator(ch: char) -> bool {
    matches!(ch, '"' | '\'' | '`' | '<' | '>' | '|' | '\n' | '\r' | '\t')
}

fn is_trailing_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | ';' | ':' | ')' | ']' | '}' | '!' | '?')
}

/// End index (exclusive) of the path starting at `start`, or `None` if what
/// starts there is not a path.
fn path_span(chars: &[char], start: usize) -> Option<usize> {
    let kind = path_kind_at(chars, start)?;
    let mut end = run_end(chars, start);
    // A single space continues the path when the run after it carries a
    // separator: `C:\Program Files\App\x.dll` is one path, but
    // `C:\Data because it is locked` stops at `Data`.
    while let Some((next_start, next_end)) = run_after_space(chars, end) {
        if !chars[next_start..next_end]
            .iter()
            .copied()
            .any(is_separator)
        {
            break;
        }
        end = next_end;
    }
    while end > start && is_trailing_punct(chars[end - 1]) {
        end -= 1;
    }
    let span = chars.get(start..end)?;
    let separators = span.iter().copied().filter(|c| is_separator(*c)).count();
    let long_enough = match kind {
        PathKind::Unc => span.len() > 3,
        PathKind::Drive => span.len() > 3,
        // `/tmp/x` yes, `/x` no: one separator alone is too weak a signal to
        // rewrite prose over.
        PathKind::Posix => separators >= 2 && span.len() > 3,
    };
    long_enough.then_some(end)
}

fn path_kind_at(chars: &[char], start: usize) -> Option<PathKind> {
    let first = *chars.get(start)?;
    if first == '\\' && chars.get(start + 1) == Some(&'\\') {
        return Some(PathKind::Unc);
    }
    if first.is_ascii_alphabetic()
        && chars.get(start + 1) == Some(&':')
        && chars.get(start + 2).copied().is_some_and(is_separator)
    {
        return Some(PathKind::Drive);
    }
    if is_separator(first) {
        return Some(PathKind::Posix);
    }
    None
}

/// End of the whitespace-delimited run beginning at `from`.
fn run_end(chars: &[char], from: usize) -> usize {
    let mut end = from;
    while end < chars.len() && !chars[end].is_whitespace() && !is_hard_terminator(chars[end]) {
        end += 1;
    }
    end
}

/// `(start, end)` of the run following exactly one space at `at`.
fn run_after_space(chars: &[char], at: usize) -> Option<(usize, usize)> {
    if chars.get(at) != Some(&' ') {
        return None;
    }
    let next = at + 1;
    let ch = *chars.get(next)?;
    if ch.is_whitespace() || is_hard_terminator(ch) {
        return None;
    }
    let end = run_end(chars, next);
    (end > next).then_some((next, end))
}

// ---------------------------------------------------------------------------
// Free-text hygiene (modelled on `ai::provider::sanitize_provider_detail`)
// ---------------------------------------------------------------------------

/// Strip control characters, collapse whitespace, truncate. Applied to
/// untrusted strings (OS error text, the webview's user agent) *before* they
/// reach the bundle, so redaction works on one line rather than on something
/// carrying an embedded newline or a megabyte of noise.
pub fn sanitize_text(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.chars().count() > max_chars {
        cleaned.chars().take(max_chars).collect::<String>() + "…"
    } else {
        cleaned
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn salt(byte: u8) -> RedactionSalt {
        RedactionSalt::from_bytes([byte; 32])
    }

    fn redactor(byte: u8) -> PathRedactor {
        PathRedactor::redacting(salt(byte))
    }

    #[test]
    fn identical_paths_share_a_token_within_one_bundle() {
        let r = redactor(7);
        let a = r.token_for("D:\\Data\\Reports");
        let b = r.token_for("D:\\Data\\Reports");
        assert_eq!(a, b);
        assert_ne!(a, r.token_for("D:\\Data\\Other"));
    }

    #[test]
    fn normalisation_folds_case_and_separators_but_not_different_paths() {
        let r = redactor(7);
        assert_eq!(r.token_for("D:\\Data"), r.token_for("d:/data"));
        assert_eq!(r.token_for("D:\\Data\\"), r.token_for("D:\\Data"));
        assert_ne!(r.token_for("D:\\Data"), r.token_for("D:\\Data2"));
    }

    #[test]
    fn a_different_salt_gives_a_different_token() {
        assert_ne!(
            redactor(1).token_for("D:\\Data"),
            redactor(2).token_for("D:\\Data")
        );
    }

    #[test]
    fn random_salts_differ() {
        assert_ne!(
            PathRedactor::redacting(RedactionSalt::random()).token_for("D:\\Data"),
            PathRedactor::redacting(RedactionSalt::random()).token_for("D:\\Data")
        );
    }

    #[test]
    fn a_token_carries_no_fragment_of_the_path() {
        let r = redactor(7);
        let token = r.token_for("D:\\Finance\\Payroll\\2026\\salaries.xlsx");
        assert!(token.starts_with("<path:") && token.ends_with('>'));
        for fragment in ["Finance", "Payroll", "salaries", "xlsx", "2026", "D:"] {
            assert!(
                !token.contains(fragment),
                "token leaked {fragment}: {token}"
            );
        }
        // Hex body only: nothing survives that could be decoded back.
        let body = token
            .trim_start_matches("<path:")
            .trim_end_matches('>')
            .to_string();
        assert_eq!(body.len(), TOKEN_BYTES * 2);
        assert!(body.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn drive_unc_and_extended_length_paths_are_all_recognised() {
        let r = redactor(7);
        for raw in [
            "C:\\Users\\ada\\report.docx",
            "\\\\fileserver\\finance\\2026",
            "\\\\?\\C:\\Very\\Long\\Path",
            "\\\\?\\UNC\\fileserver\\finance",
            "/Users/ada/Documents/report.pdf",
        ] {
            let out = r.text(&format!("could not open {raw} (os error 5)"));
            assert!(out.contains("<path:"), "not tokenised: {raw} -> {out}");
            assert!(!out.contains(raw), "raw path survived: {out}");
        }
    }

    #[test]
    fn a_path_with_spaces_survives_as_one_token() {
        let r = redactor(7);
        let out = r.text("Access is denied. (os error 5) C:\\Program Files\\OmniSpace\\app.exe");
        assert!(!out.contains("Program Files"), "{out}");
        assert!(!out.contains("OmniSpace\\app.exe"), "{out}");
        assert!(out.contains("Access is denied."), "{out}");
    }

    #[test]
    fn prose_after_a_path_is_left_readable() {
        let r = redactor(7);
        let out = r.text("C:\\Data was unreadable because the share went away");
        assert!(
            out.contains("was unreadable because the share went away"),
            "{out}"
        );
        assert!(!out.contains("C:\\Data"), "{out}");
    }

    #[test]
    fn text_that_only_looks_like_a_path_is_untouched() {
        let r = redactor(7);
        for raw in [
            "records and/or folders",
            "Data (D:)",
            "read 12/20 batches",
            "a ratio of 3/4",
        ] {
            assert_eq!(r.text(raw), raw, "over-redacted: {raw}");
        }
    }

    #[test]
    fn a_path_in_error_details_is_redacted_via_the_known_path_sweep() {
        // The case that is easy to miss: `AppError::details` is
        // `err.to_string()` from rusqlite/io and quotes the path in prose,
        // sometimes with punctuation the pattern scan alone would fumble.
        let mut doc = json!({
            "scanErrors": [{
                "path": "D:\\Finance\\Payroll",
                "message": "Access to 'D:\\Finance\\Payroll' is denied",
                "details": "unable to open database file: d:\\finance\\payroll\\scan.db"
            }]
        });
        let mut r = redactor(7);
        r.scrub(&mut doc);
        let json = serde_json::to_string(&doc).unwrap();
        for fragment in ["finance", "payroll", "scan.db"] {
            assert!(
                !json.to_lowercase().contains(fragment),
                "{fragment}: {json}"
            );
        }
        assert!(json.contains("is denied"), "{json}");
    }

    #[test]
    fn the_same_path_tokenises_identically_across_fields_of_one_document() {
        let mut doc = json!({
            "sessions": [{ "target": { "displayPath": "D:\\Data", "internalPath": "\\\\?\\D:\\Data" } }],
            "scanErrors": [{ "path": "D:\\Data", "message": "D:\\Data went away" }]
        });
        let mut r = redactor(7);
        r.scrub(&mut doc);
        let display = doc["sessions"][0]["target"]["displayPath"]
            .as_str()
            .unwrap();
        let error_path = doc["scanErrors"][0]["path"].as_str().unwrap();
        assert_eq!(display, error_path);
        assert!(doc["scanErrors"][0]["message"]
            .as_str()
            .unwrap()
            .contains(display));
    }

    #[test]
    fn verbatim_mode_never_alters_a_path() {
        let mut doc = json!({
            "target": { "displayPath": "D:\\Data" },
            "message": "D:\\Data went away",
            "apiKey": "sk-live-should-never-appear"
        });
        let mut r = PathRedactor::verbatim();
        r.scrub(&mut doc);
        assert_eq!(doc["target"]["displayPath"], "D:\\Data");
        assert_eq!(doc["message"], "D:\\Data went away");
        // Secrets are scrubbed in both modes.
        assert_eq!(doc["apiKey"], REDACTED);
    }

    #[test]
    fn secret_shaped_keys_are_scrubbed_in_redacting_mode_too() {
        let mut doc = json!({
            "apiKey": "sk-live-1", "token": "t", "password": "p",
            "nested": { "authorization": "Bearer abc", "cookie": "sid=1" }
        });
        let mut r = redactor(7);
        r.scrub(&mut doc);
        let json = serde_json::to_string(&doc).unwrap();
        for leaked in ["sk-live-1", "Bearer abc", "sid=1"] {
            assert!(!json.contains(leaked), "{json}");
        }
    }

    #[test]
    fn array_elements_inherit_their_key() {
        let mut doc = json!({ "deniedPaths": ["D:\\A\\one", "D:\\A\\two"] });
        let mut r = redactor(7);
        r.scrub(&mut doc);
        for item in doc["deniedPaths"].as_array().unwrap() {
            let text = item.as_str().unwrap();
            assert!(text.starts_with("<path:"), "{text}");
        }
    }

    #[test]
    fn sanitize_text_flattens_control_characters_and_truncates() {
        assert_eq!(sanitize_text("a\nb\t c", 100), "a b c");
        assert_eq!(sanitize_text("abcdef", 3), "abc…");
    }

    #[test]
    fn ancestors_stop_at_the_root() {
        let ancestors = ancestors_of("D:\\A\\B\\C");
        assert_eq!(ancestors, vec!["d:\\a\\b\\c", "d:\\a\\b", "d:\\a"]);
    }
}
