//! The privileged filesystem seam (ADR-015 decision 11).
//!
//! Every Win32 call the helper makes is behind this trait, so the dispatcher in
//! [`crate::exec`] — which is where allowlisting and every refusal path live —
//! runs against an in-memory fake on the development platform and against
//! handles on Windows. If a caller of this trait ever needs a `#[cfg]`, the
//! abstraction has been drawn in the wrong place.
//!
//! The contract that makes the trait safe to implement: **`resolve` must open a
//! handle and report what the kernel actually opened**, never parse the string
//! it was given. `Resolved::canonical` is the answer to
//! `GetFinalPathNameByHandleW(FILE_NAME_NORMALIZED | VOLUME_NAME_GUID)`, and
//! `volume_serial`/`file_id` come from `FILE_ID_INFO`. Containment is then
//! decided against those, not against the caller's string.

use crate::protocol::{DirEntry, RefusalCode};

/// What the kernel says an opened path actually is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// `GetFinalPathNameByHandleW` output: normalised, 8.3 names expanded,
    /// volume named by GUID rather than by a per-session drive letter.
    pub canonical: String,
    pub is_dir: bool,
    /// Set when the object is a reparse point. Opened with
    /// `FILE_FLAG_OPEN_REPARSE_POINT`, so this describes the link itself and
    /// never its target.
    pub is_reparse: bool,
    pub volume_serial: u64,
    pub file_id: u128,
    pub size: u64,
    pub modified_ms: Option<i64>,
}

impl Resolved {
    /// Two resolutions naming the same object. Used to confirm the root has not
    /// been swapped underneath the helper between requests.
    pub fn is_same_object(&self, other: &Self) -> bool {
        self.volume_serial == other.volume_serial && self.file_id == other.file_id
    }
}

/// The filesystem operations an elevated OmniSpace process performs.
///
/// Nothing here takes a command, a module path, or anything else that could
/// become an execution primitive; the trait is the allowlist, exactly as
/// `FileMutator` is in the unelevated engine.
pub trait PrivilegedFs {
    /// Open and canonicalise the root this helper was launched for. Called
    /// once, before any request is read, and the handle is held for the
    /// process's lifetime so the directory object cannot be replaced.
    fn pin_root(&mut self, raw: &str) -> Result<Resolved, RefusalCode>;

    /// Open one path and report what was opened.
    fn resolve(&self, raw: &str) -> Result<Resolved, RefusalCode>;

    /// Immediate children of an already-resolved directory. The `bool` is set
    /// when more children existed than the caller's limit allowed.
    fn read_dir(&self, dir: &Resolved, limit: usize) -> Result<(Vec<DirEntry>, bool), RefusalCode>;

    /// Permanently remove one file or empty directory, acting on a handle.
    #[cfg(feature = "elevated-writes")]
    fn delete(&self, target: &Resolved) -> Result<(), RefusalCode>;

    /// Rename within the same parent directory.
    #[cfg(feature = "elevated-writes")]
    fn rename(&self, target: &Resolved, new_name: &str) -> Result<(), RefusalCode>;

    /// Move `target` into `dest_dir` under `dest_name`.
    #[cfg(feature = "elevated-writes")]
    fn move_into(
        &self,
        target: &Resolved,
        dest_dir: &Resolved,
        dest_name: &str,
    ) -> Result<(), RefusalCode>;

    /// Copy `target` into `dest_dir` under `dest_name`, failing if it exists.
    #[cfg(feature = "elevated-writes")]
    fn copy_into(
        &self,
        target: &Resolved,
        dest_dir: &Resolved,
        dest_name: &str,
    ) -> Result<(), RefusalCode>;
}

// ---------------------------------------------------------------------------
// A fake, for testing the dispatcher without a filesystem
// ---------------------------------------------------------------------------

/// An in-memory tree used by the dispatcher tests.
///
/// It is not a filesystem simulator and does not try to be. Its only job is to
/// return `Resolved` values the dispatcher can reason about, including the
/// awkward ones: a path that canonicalises somewhere else entirely (what a
/// junction does), and an object that is a reparse point.
#[derive(Debug, Default, Clone)]
pub struct FakeFs {
    entries: Vec<FakeEntry>,
    root: Option<Resolved>,
}

#[derive(Debug, Clone)]
struct FakeEntry {
    raw: String,
    resolved: Resolved,
    children: Vec<DirEntry>,
}

impl FakeFs {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add an object whose canonical form is derived from its raw path.
    pub fn dir(mut self, raw: &str, canonical: &str) -> Self {
        self.entries.push(FakeEntry {
            raw: raw.into(),
            resolved: Self::make(canonical, true, false, self.entries.len() as u128),
            children: Vec::new(),
        });
        self
    }

    pub fn file(mut self, raw: &str, canonical: &str) -> Self {
        self.entries.push(FakeEntry {
            raw: raw.into(),
            resolved: Self::make(canonical, false, false, self.entries.len() as u128),
            children: Vec::new(),
        });
        self
    }

    /// An object that is a reparse point. The dispatcher must refuse it.
    pub fn reparse(mut self, raw: &str, canonical: &str) -> Self {
        self.entries.push(FakeEntry {
            raw: raw.into(),
            resolved: Self::make(canonical, true, true, self.entries.len() as u128),
            children: Vec::new(),
        });
        self
    }

    /// Give a directory some children to enumerate.
    pub fn with_children(mut self, raw: &str, names: &[&str]) -> Self {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.raw == raw) {
            entry.children = names
                .iter()
                .map(|name| DirEntry {
                    name: (*name).into(),
                    is_dir: false,
                    is_reparse: false,
                    size: 1,
                    modified_ms: None,
                })
                .collect();
        }
        self
    }

    /// Give a directory an explicit, ordered list of children.
    ///
    /// The general form of [`FakeFs::with_children`], which can only ever
    /// produce files: a caller that needs a subdirectory to appear in a
    /// listing (so it can itself be resolved and read one level down) builds
    /// the `DirEntry`s by hand and hands them here.
    pub fn with_entries(mut self, raw: &str, entries: Vec<DirEntry>) -> Self {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.raw == raw) {
            entry.children = entries;
        }
        self
    }

    /// Put an object on a different volume, so containment must fail even when
    /// the strings line up.
    pub fn on_volume(mut self, raw: &str, volume_serial: u64) -> Self {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.raw == raw) {
            entry.resolved.volume_serial = volume_serial;
        }
        self
    }

    fn make(canonical: &str, is_dir: bool, is_reparse: bool, file_id: u128) -> Resolved {
        Resolved {
            canonical: canonical.into(),
            is_dir,
            is_reparse,
            volume_serial: 1,
            file_id,
            size: if is_dir { 0 } else { 42 },
            modified_ms: Some(1_760_000_000_000),
        }
    }

    fn find(&self, raw: &str) -> Option<&FakeEntry> {
        self.entries.iter().find(|entry| entry.raw == raw)
    }
}

impl PrivilegedFs for FakeFs {
    fn pin_root(&mut self, raw: &str) -> Result<Resolved, RefusalCode> {
        let resolved = self
            .find(raw)
            .ok_or(RefusalCode::NotFound)?
            .resolved
            .clone();
        self.root = Some(resolved.clone());
        Ok(resolved)
    }

    fn resolve(&self, raw: &str) -> Result<Resolved, RefusalCode> {
        self.find(raw)
            .map(|entry| entry.resolved.clone())
            .ok_or(RefusalCode::NotFound)
    }

    fn read_dir(&self, dir: &Resolved, limit: usize) -> Result<(Vec<DirEntry>, bool), RefusalCode> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.resolved.canonical == dir.canonical)
            .ok_or(RefusalCode::NotFound)?;
        let truncated = entry.children.len() > limit;
        Ok((
            entry.children.iter().take(limit).cloned().collect(),
            truncated,
        ))
    }

    #[cfg(feature = "elevated-writes")]
    fn delete(&self, _target: &Resolved) -> Result<(), RefusalCode> {
        Ok(())
    }

    #[cfg(feature = "elevated-writes")]
    fn rename(&self, _target: &Resolved, _new_name: &str) -> Result<(), RefusalCode> {
        Ok(())
    }

    #[cfg(feature = "elevated-writes")]
    fn move_into(
        &self,
        _target: &Resolved,
        _dest_dir: &Resolved,
        _dest_name: &str,
    ) -> Result<(), RefusalCode> {
        Ok(())
    }

    #[cfg(feature = "elevated-writes")]
    fn copy_into(
        &self,
        _target: &Resolved,
        _dest_dir: &Resolved,
        _dest_name: &str,
    ) -> Result<(), RefusalCode> {
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_same_object_is_recognised_by_id_not_by_name() {
        let a = FakeFs::make(r"\\?\Volume{1}\a", true, false, 7);
        let mut b = FakeFs::make(r"\\?\Volume{1}\b", true, false, 7);
        assert!(
            a.is_same_object(&b),
            "same volume and file id is the same object"
        );
        b.volume_serial = 2;
        assert!(
            !a.is_same_object(&b),
            "a different volume is a different object"
        );
    }

    #[test]
    fn the_fake_reports_truncation_when_children_exceed_the_limit() {
        let fs = FakeFs::new()
            .dir(r"C:\d", r"\\?\Volume{1}\d")
            .with_children(r"C:\d", &["a", "b", "c"]);
        let root = fs.resolve(r"C:\d").unwrap();
        let (entries, truncated) = fs.read_dir(&root, 2).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(truncated);
        let (all, truncated) = fs.read_dir(&root, 10).unwrap();
        assert_eq!(all.len(), 3);
        assert!(!truncated);
    }

    #[test]
    fn an_unknown_path_is_not_found_rather_than_invented() {
        let fs = FakeFs::new().dir(r"C:\d", r"\\?\Volume{1}\d");
        assert_eq!(fs.resolve(r"C:\nope"), Err(RefusalCode::NotFound));
    }
}
