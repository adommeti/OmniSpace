//! ZIP archive creation (ARCHITECTURE.md §17, PRD FR-901).
//!
//! "Archive" means one thing in V1: write a ZIP at a destination the user
//! chose. It never removes an original, never moves anything, and never
//! implies a later delete. Moving files into an archive *directory* is a Move
//! and goes through the normal move path.
//!
//! A cancelled or failed archive leaves no half-written file claiming to be
//! one: the partial ZIP is removed.

use std::collections::HashSet;
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::domain::{CancellationToken, ItemIssue, ObjectType};

use super::plan::{utc_civil, ResolvedItem};
use super::validate::Rejection;

const READ_BUFFER: usize = 256 * 1024;
/// Guard against a selection that expands into an unbounded archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 200_000;

/// Builds one ZIP, item by item, so every source item gets its own journal
/// row rather than disappearing into a single batch result.
pub struct ArchiveBuilder {
    /// `None` once the archive has been closed or abandoned; the `Option` is
    /// what lets `Drop` clean up a builder that was never finished.
    writer: Option<ZipWriter<BufWriter<fs::File>>>,
    destination: PathBuf,
    names: HashSet<String>,
    entries: usize,
    finished: bool,
}

impl ArchiveBuilder {
    /// Create the destination file. Fails rather than overwriting: choosing to
    /// replace an existing archive is the caller's decision, made earlier.
    pub fn create(destination: &Path) -> Result<Self, Rejection> {
        super::fsops::ensure_parent(destination)?;
        let file = fs::File::create(destination).map_err(|e| Rejection::io(&e))?;
        Ok(Self {
            writer: Some(ZipWriter::new(BufWriter::new(file))),
            destination: destination.to_path_buf(),
            names: HashSet::new(),
            entries: 0,
            finished: false,
        })
    }

    /// Add one selected item: a file becomes one entry, a directory becomes
    /// every file beneath it. Returns the bytes read from the source.
    pub fn add(
        &mut self,
        item: &ResolvedItem,
        cancel: &CancellationToken,
    ) -> Result<u64, Rejection> {
        let base = entry_base(item);
        match item.object_type {
            ObjectType::Directory => self.add_tree(&item.source, &base, cancel),
            ObjectType::File => self.add_file(&item.source, &base, cancel),
            _ => Err(Rejection {
                issue: ItemIssue::Unsupported,
                os_code: None,
                message: "Only files and folders can be archived".into(),
            }),
        }
    }

    fn add_tree(
        &mut self,
        root: &Path,
        base: &str,
        cancel: &CancellationToken,
    ) -> Result<u64, Rejection> {
        let mut read = 0u64;
        let mut stack = vec![(root.to_path_buf(), base.to_string())];
        while let Some((dir, prefix)) = stack.pop() {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            let entries = fs::read_dir(&dir).map_err(|e| Rejection::io(&e))?;
            for entry in entries {
                let entry = entry.map_err(|e| Rejection::io(&e))?;
                let file_type = entry.file_type().map_err(|e| Rejection::io(&e))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let child = format!("{prefix}/{name}");
                if file_type.is_dir() {
                    stack.push((entry.path(), child));
                } else if file_type.is_file() {
                    read += self.add_file(&entry.path(), &child, cancel)?;
                }
                // Links are not followed: an archive must not silently pull in
                // whatever a junction points at.
            }
        }
        Ok(read)
    }

    fn add_file(
        &mut self,
        source: &Path,
        name: &str,
        cancel: &CancellationToken,
    ) -> Result<u64, Rejection> {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if self.entries >= MAX_ARCHIVE_ENTRIES {
            return Err(Rejection {
                issue: ItemIssue::Unsupported,
                os_code: None,
                message: format!("An archive holds at most {MAX_ARCHIVE_ENTRIES} files"),
            });
        }
        let meta = fs::metadata(source).map_err(|e| Rejection::io(&e))?;
        let mut options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            // 4 GiB entries need the ZIP64 fields.
            .large_file(meta.len() >= u32::MAX as u64);
        if let Some(time) = archive_time(&meta) {
            options = options.last_modified_time(time);
        }
        let entry_name = self.unique_name(name);
        self.writer
            .as_mut()
            .ok_or_else(closed)?
            .start_file(entry_name, options)
            .map_err(zip_failure)?;
        self.entries += 1;

        let mut input = fs::File::open(source).map_err(|e| Rejection::io(&e))?;
        let mut buf = vec![0u8; READ_BUFFER];
        let mut read = 0u64;
        loop {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            let n = match input.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(Rejection::io(&e)),
            };
            self.writer
                .as_mut()
                .ok_or_else(closed)?
                .write_all(&buf[..n])
                .map_err(|e| Rejection::io(&e))?;
            read += n as u64;
        }
        Ok(read)
    }

    /// Two selected items can share a leaf name. Suffix rather than overwrite,
    /// so nothing silently vanishes from the archive.
    fn unique_name(&mut self, name: &str) -> String {
        let clean = sanitise_entry(name);
        if self.names.insert(clean.clone()) {
            return clean;
        }
        let (stem, ext) = match clean.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() => (stem.to_string(), Some(ext.to_string())),
            _ => (clean.clone(), None),
        };
        for n in 2..10_000u32 {
            let candidate = match &ext {
                Some(ext) => format!("{stem} ({n}).{ext}"),
                None => format!("{stem} ({n})"),
            };
            if self.names.insert(candidate.clone()) {
                return candidate;
            }
        }
        clean
    }

    pub fn entry_count(&self) -> usize {
        self.entries
    }

    /// Close the archive. Only after this does the destination hold a valid ZIP.
    pub fn finish(mut self) -> Result<(), Rejection> {
        self.finished = true;
        let writer = self.writer.take().ok_or_else(closed)?;
        let inner = writer.finish().map_err(zip_failure)?;
        let mut file = inner.into_inner().map_err(|e| Rejection {
            issue: ItemIssue::FailedIo,
            os_code: None,
            message: e.to_string(),
        })?;
        file.flush().map_err(|e| Rejection::io(&e))?;
        Ok(())
    }

    /// Give up and remove the partial file.
    pub fn abandon(mut self) {
        self.finished = true;
        let destination = std::mem::take(&mut self.destination);
        drop(self.writer.take());
        let _ = fs::remove_file(destination);
    }
}

impl Drop for ArchiveBuilder {
    fn drop(&mut self) {
        // A builder dropped on an error path (a panic, an early return the
        // service did not model) must not leave a truncated ZIP behind.
        if !self.finished && !self.destination.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.destination);
        }
    }
}

/// Entry path for a selected item: its path relative to the scan root, so an
/// archive of a subtree keeps its shape.
fn entry_base(item: &ResolvedItem) -> String {
    if item.relative.is_empty() {
        item.name.clone()
    } else {
        item.relative.clone()
    }
}

/// ZIP entry names are `/`-separated, relative, and never escape the archive.
pub fn sanitise_entry(name: &str) -> String {
    let replaced = name.replace('\\', "/");
    let parts: Vec<&str> = replaced
        .split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect();
    if parts.is_empty() {
        "entry".to_string()
    } else {
        parts.join("/")
    }
}

fn archive_time(meta: &fs::Metadata) -> Option<zip::DateTime> {
    let ms = super::validate::modified_ms(meta)?;
    let (y, m, d, h, min, s) = utc_civil(ms);
    let year = u16::try_from(y).ok()?;
    zip::DateTime::from_date_and_time(year, m as u8, d as u8, h as u8, min as u8, s as u8).ok()
}

fn zip_failure(err: zip::result::ZipError) -> Rejection {
    if let zip::result::ZipError::Io(io) = &err {
        return Rejection::io(io);
    }
    Rejection {
        issue: ItemIssue::FailedIo,
        os_code: None,
        message: err.to_string(),
    }
}

fn closed() -> Rejection {
    Rejection {
        issue: ItemIssue::FailedIo,
        os_code: None,
        message: "The archive is already closed".into(),
    }
}

fn cancelled() -> Rejection {
    Rejection {
        issue: ItemIssue::Cancelled,
        os_code: None,
        message: "Cancelled".into(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::domain::{NodeId, ScanId};

    fn item(path: &Path, relative: &str, object_type: ObjectType) -> ResolvedItem {
        ResolvedItem {
            scan_id: ScanId::new("scan-1"),
            node_id: NodeId(1),
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            display_path: path.to_string_lossy().into_owned(),
            source: path.to_path_buf(),
            object_type,
            size: 0,
            modified_at: None,
            identity: None,
            destination: None,
            destination_display: None,
            relative: relative.to_string(),
            issue: None,
        }
    }

    fn entry_names(zip_path: &Path) -> Vec<String> {
        let file = fs::File::open(zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().to_string())
            .collect()
    }

    #[test]
    fn a_file_and_a_tree_become_entries_and_originals_stay() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        fs::write(&a, b"hello").unwrap();
        let dir = tmp.path().join("tree/inner");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("b.txt"), b"world").unwrap();

        let zip_path = tmp.path().join("out.zip");
        let mut builder = ArchiveBuilder::create(&zip_path).unwrap();
        let cancel = CancellationToken::new();
        assert_eq!(
            builder
                .add(&item(&a, "a.txt", ObjectType::File), &cancel)
                .unwrap(),
            5
        );
        assert_eq!(
            builder
                .add(
                    &item(&tmp.path().join("tree"), "tree", ObjectType::Directory),
                    &cancel
                )
                .unwrap(),
            5
        );
        builder.finish().unwrap();

        let mut names = entry_names(&zip_path);
        names.sort();
        assert_eq!(names, vec!["a.txt", "tree/inner/b.txt"]);
        assert!(a.exists(), "archiving never removes the original");
        assert!(dir.join("b.txt").exists());
    }

    #[test]
    fn two_items_with_the_same_leaf_name_both_survive() {
        let tmp = tempfile::tempdir().unwrap();
        let one = tmp.path().join("one/report.txt");
        let two = tmp.path().join("two/report.txt");
        fs::create_dir_all(one.parent().unwrap()).unwrap();
        fs::create_dir_all(two.parent().unwrap()).unwrap();
        fs::write(&one, b"1").unwrap();
        fs::write(&two, b"2").unwrap();

        let zip_path = tmp.path().join("out.zip");
        let mut builder = ArchiveBuilder::create(&zip_path).unwrap();
        let cancel = CancellationToken::new();
        builder
            .add(&item(&one, "report.txt", ObjectType::File), &cancel)
            .unwrap();
        builder
            .add(&item(&two, "report.txt", ObjectType::File), &cancel)
            .unwrap();
        builder.finish().unwrap();

        let mut names = entry_names(&zip_path);
        names.sort();
        assert_eq!(names, vec!["report (2).txt", "report.txt"]);
    }

    #[test]
    fn a_cancelled_archive_leaves_no_file_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        fs::write(&a, b"hello").unwrap();
        let zip_path = tmp.path().join("out.zip");
        let mut builder = ArchiveBuilder::create(&zip_path).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let rejection = builder
            .add(&item(&a, "a.txt", ObjectType::File), &cancel)
            .unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Cancelled);
        builder.abandon();
        assert!(!zip_path.exists());
    }

    #[test]
    fn entry_names_cannot_escape_the_archive() {
        assert_eq!(sanitise_entry("..\\..\\evil.txt"), "evil.txt");
        assert_eq!(sanitise_entry("/abs/path.txt"), "abs/path.txt");
        assert_eq!(sanitise_entry("a\\b\\c.txt"), "a/b/c.txt");
        assert_eq!(sanitise_entry("./"), "entry");
    }
}
