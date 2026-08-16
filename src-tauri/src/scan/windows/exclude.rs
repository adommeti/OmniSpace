//! Exclusion patterns (PRD FR-1300 "Exclusions"; wizard validation in
//! `src/lib/validation/paths.ts` accepts "path prefix or glob").
//!
//! Matching is case-insensitive (Windows semantics) and supports `*` / `?`.
//!
//! * Absolute pattern (`D:\Data\node_modules`, `\\srv\share\tmp`, wildcards
//!   allowed): excludes the object whose display path equals it and
//!   everything below it.
//! * Pattern containing a separator (`cache\*.tmp`, `*\bin`): matched
//!   against the tail of the display path, component-aligned.
//! * Bare pattern (`*.tmp`, `node_modules`): matched against the entry name.
//!
//! Excluded objects are not recorded and excluded directories are not
//! descended; nothing about them is silently *lost* — the user asked.

#[derive(Debug, Clone, PartialEq, Eq)]
enum Rule {
    /// Display path equal to, or below, this absolute pattern.
    AbsolutePrefix(Vec<char>),
    /// Display path ends with this component-aligned tail.
    PathTail(Vec<char>),
    /// Entry name matches.
    Name(Vec<char>),
}

#[derive(Debug, Clone, Default)]
pub struct Exclusions {
    rules: Vec<Rule>,
}

impl Exclusions {
    pub fn new(patterns: &[String]) -> Self {
        let rules = patterns
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .map(|p| {
                let lowered: Vec<char> = p.to_lowercase().chars().collect();
                if is_absolute(p) {
                    let mut chars = lowered;
                    while chars.len() > 3 && chars.last() == Some(&'\\') {
                        chars.pop();
                    }
                    Rule::AbsolutePrefix(chars)
                } else if p.contains('\\') {
                    Rule::PathTail(lowered)
                } else {
                    Rule::Name(lowered)
                }
            })
            .collect();
        Self { rules }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// `name` is the entry's own name, `display_path` its full display path.
    pub fn is_excluded(&self, name: &str, display_path: &str) -> bool {
        if self.rules.is_empty() {
            return false;
        }
        let name_l: Vec<char> = name.to_lowercase().chars().collect();
        let path_l: Vec<char> = display_path.to_lowercase().chars().collect();
        self.rules.iter().any(|rule| match rule {
            Rule::Name(pat) => glob_match(pat, &name_l),
            Rule::PathTail(pat) => tail_match(pat, &path_l),
            Rule::AbsolutePrefix(pat) => prefix_match(pat, &path_l),
        })
    }
}

fn is_absolute(p: &str) -> bool {
    let b = p.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') || p.starts_with("\\\\")
}

/// Path equals `pat` or starts with `pat` followed by a separator.
fn prefix_match(pat: &[char], path: &[char]) -> bool {
    if glob_match(pat, path) {
        return true;
    }
    // Try every prefix of `path` ending right before a separator.
    path.iter()
        .enumerate()
        .filter(|(_, c)| **c == '\\')
        .any(|(i, _)| glob_match(pat, &path[..i]))
}

/// `pat` matches the whole path or a suffix that starts right after a separator.
fn tail_match(pat: &[char], path: &[char]) -> bool {
    if glob_match(pat, path) {
        return true;
    }
    path.iter()
        .enumerate()
        .filter(|(_, c)| **c == '\\')
        .any(|(i, _)| glob_match(pat, &path[i + 1..]))
}

/// Iterative wildcard match: `*` any run (including separators), `?` one char.
fn glob_match(pat: &[char], text: &[char]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (usize::MAX, 0usize);
    while t < text.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star_p = p;
            star_t = t;
            p += 1;
        } else if star_p != usize::MAX {
            p = star_p + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ex(patterns: &[&str]) -> Exclusions {
        Exclusions::new(&patterns.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn name_globs_are_case_insensitive() {
        let e = ex(&["*.TMP", "node_modules", "?ache"]);
        assert!(e.is_excluded("a.tmp", "D:\\x\\a.tmp"));
        assert!(e.is_excluded("Node_Modules", "D:\\x\\Node_Modules"));
        assert!(e.is_excluded("Cache", "D:\\x\\Cache"));
        assert!(!e.is_excluded("cache2", "D:\\x\\cache2"));
        assert!(!e.is_excluded("a.tmpx", "D:\\x\\a.tmpx"));
    }

    #[test]
    fn absolute_prefix_excludes_subtree_only() {
        let e = ex(&["D:\\Data\\node_modules\\", "\\\\srv\\share\\tmp"]);
        assert!(e.is_excluded("node_modules", "d:\\data\\node_modules"));
        assert!(e.is_excluded("x", "D:\\Data\\node_modules\\x\\y"));
        assert!(!e.is_excluded("node_modules2", "D:\\Data\\node_modules2"));
        assert!(!e.is_excluded("node_modules", "D:\\Other\\node_modules"));
        assert!(e.is_excluded("f", "\\\\SRV\\share\\tmp\\f"));
        assert!(!e.is_excluded("tmp", "\\\\srv\\share2\\tmp"));
    }

    #[test]
    fn path_tail_patterns_are_component_aligned() {
        let e = ex(&["bin\\*.dll", "*\\obj"]);
        assert!(e.is_excluded("a.dll", "C:\\p\\bin\\a.dll"));
        assert!(!e.is_excluded("a.dll", "C:\\p\\xbin\\a.dll"));
        assert!(e.is_excluded("obj", "C:\\p\\src\\obj"));
        assert!(!e.is_excluded("obj", "obj"));
    }

    #[test]
    fn empty_and_blank_patterns_match_nothing() {
        let e = ex(&["", "  "]);
        assert!(e.is_empty());
        assert!(!e.is_excluded("anything", "C:\\anything"));
        assert!(glob_match(&['*'], &[]));
        assert!(!glob_match(&['?'], &[]));
    }
}
