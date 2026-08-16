//! In-memory `DirectoryLister` used to test the walker on every platform.
//! Paths are keyed by [`WinPath::cycle_key`] (case-insensitive extended form).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::lister::{DirIter, DirectoryLister, FileIdentity, FileInfo, FileInfoRequest, OsError};
use super::metadata::{RawEntry, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT};
use super::path::WinPath;

/// `ERROR_ACCESS_DENIED`.
pub const ACCESS_DENIED: u32 = 5;
/// `ERROR_PATH_NOT_FOUND`.
pub const PATH_NOT_FOUND: u32 = 3;
/// `ERROR_BAD_NETPATH`.
pub const BAD_NETPATH: u32 = 53;

#[derive(Debug, Clone, Default)]
struct FakeDir {
    entries: Vec<RawEntry>,
    open_error: Option<OsError>,
    /// Fail with this error after yielding N entries.
    fail_after: Option<(usize, OsError)>,
    /// Physical target for reparse directories.
    final_path: Option<String>,
    delay_per_entry: Duration,
}

/// Fake filesystem. Build with the fluent helpers, wrap in `Arc`, hand to
/// `WindowsDirectoryScanner::with_lister`.
#[derive(Debug, Default)]
pub struct FakeFs {
    dirs: Mutex<HashMap<String, FakeDir>>,
    /// Per-file handle metadata (`file_info`), keyed like `dirs`.
    infos: Mutex<HashMap<String, Result<FileInfo, OsError>>>,
    /// Number of `open_dir` calls (concurrency/backpressure assertions).
    pub opens: AtomicUsize,
    /// Number of `file_info` calls (profile gating assertions).
    pub info_calls: AtomicUsize,
}

/// Cluster size the fake uses to derive a default allocated size.
pub const FAKE_CLUSTER: u64 = 4_096;
/// Volume serial every fake file reports.
pub const FAKE_VOLUME_SERIAL: u64 = 0xF00D_CAFE_0000_0001;

/// Default handle metadata for a plain file of `size` bytes: cluster-rounded
/// allocation, one link, identity derived from the path.
pub fn default_info(path_key: &str, size: u64) -> FileInfo {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in path_key.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    let mut file_id = [0u8; 16];
    file_id[..8].copy_from_slice(&h.to_le_bytes());
    FileInfo {
        allocated_size: Some(size.div_ceil(FAKE_CLUSTER) * FAKE_CLUSTER),
        hard_link_count: Some(1),
        identity: Some(FileIdentity {
            volume_serial: FAKE_VOLUME_SERIAL,
            file_id,
        }),
    }
}

fn key(path: &str) -> String {
    WinPath::from_internal(path).cycle_key()
}

fn name_of(path: &str) -> String {
    path.trim_end_matches('\\')
        .rsplit('\\')
        .next()
        .unwrap_or_default()
        .to_string()
}

fn parent_of(path: &str) -> String {
    let trimmed = path.trim_end_matches('\\');
    match trimmed.rfind('\\') {
        Some(i) => trimmed[..i].to_string(),
        None => trimmed.to_string(),
    }
}

impl FakeFs {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn with_dirs<R>(&self, f: impl FnOnce(&mut HashMap<String, FakeDir>) -> R) -> R {
        let mut dirs = self.dirs.lock().unwrap_or_else(PoisonError::into_inner);
        f(&mut dirs)
    }

    fn add_entry(&self, parent: &str, entry: RawEntry) {
        if !entry.is_directory() {
            let k = key(&format!("{parent}\\{}", entry.name));
            let info = default_info(&k, entry.size);
            self.infos
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .entry(k)
                .or_insert(Ok(info));
        }
        self.with_dirs(|dirs| dirs.entry(key(parent)).or_default().entries.push(entry));
    }

    /// Override the handle metadata reported for `path`.
    pub fn info(self: &Arc<Self>, path: &str, info: FileInfo) -> Arc<Self> {
        self.infos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key(path), Ok(info));
        Arc::clone(self)
    }

    /// Make `file_info(path)` fail with a Win32 code.
    pub fn deny_info(self: &Arc<Self>, path: &str, code: u32) -> Arc<Self> {
        self.infos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                key(path),
                Err(OsError::win32(code, format!("info denied {code}"))),
            );
        Arc::clone(self)
    }

    /// Two paths sharing one identity and a link count of 2 (a hard link).
    pub fn hard_link(self: &Arc<Self>, a: &str, b: &str, size: u64) -> Arc<Self> {
        self.file(a, size);
        self.file(b, size);
        let mut info = default_info(&key(a), size);
        info.hard_link_count = Some(2);
        self.info(a, info);
        self.info(b, info)
    }

    /// Register a directory (creating the parent link).
    pub fn dir(self: &Arc<Self>, path: &str) -> Arc<Self> {
        self.with_dirs(|dirs| {
            dirs.entry(key(path)).or_default();
        });
        if key(parent_of(path).as_str()) != key(path) {
            self.add_entry(
                &parent_of(path),
                raw(&name_of(path), FILE_ATTRIBUTE_DIRECTORY, 0, 0),
            );
        }
        Arc::clone(self)
    }

    /// Root directory (no parent entry).
    pub fn root(self: &Arc<Self>, path: &str) -> Arc<Self> {
        self.with_dirs(|dirs| {
            dirs.entry(key(path)).or_default();
        });
        Arc::clone(self)
    }

    pub fn file(self: &Arc<Self>, path: &str, size: u64) -> Arc<Self> {
        self.add_entry(&parent_of(path), raw(&name_of(path), 0x20, size, 0));
        Arc::clone(self)
    }

    /// File with an arbitrary raw entry (custom attributes/tag/name bytes).
    pub fn entry(self: &Arc<Self>, parent: &str, entry: RawEntry) -> Arc<Self> {
        self.add_entry(parent, entry);
        Arc::clone(self)
    }

    /// Directory reparse point with `tag`, resolving to `target`.
    pub fn link(self: &Arc<Self>, path: &str, tag: u32, target: &str) -> Arc<Self> {
        self.add_entry(
            &parent_of(path),
            raw(
                &name_of(path),
                FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT,
                0,
                tag,
            ),
        );
        // Listing through the link yields the target's entries (and their
        // handle metadata is reachable through the link path too).
        let target_key = key(target);
        let linked = self.with_dirs(|dirs| {
            let mut linked = dirs.get(&target_key).cloned().unwrap_or_default();
            linked.final_path = Some(target.to_string());
            dirs.insert(key(path), linked.clone());
            linked
        });
        let mut infos = self.infos.lock().unwrap_or_else(PoisonError::into_inner);
        for entry in linked.entries.iter().filter(|e| !e.is_directory()) {
            let from = key(&format!("{target}\\{}", entry.name));
            let to = key(&format!("{path}\\{}", entry.name));
            if let Some(info) = infos.get(&from).cloned() {
                infos.insert(to, info);
            }
        }
        drop(infos);
        Arc::clone(self)
    }

    /// Make `open_dir(path)` fail with a Win32 code.
    pub fn deny(self: &Arc<Self>, path: &str, code: u32) -> Arc<Self> {
        self.with_dirs(|dirs| {
            dirs.entry(key(path)).or_default().open_error =
                Some(OsError::win32(code, format!("denied {code}")));
        });
        Arc::clone(self)
    }

    /// Make the listing of `path` break after `n` entries.
    pub fn break_after(self: &Arc<Self>, path: &str, n: usize, code: u32) -> Arc<Self> {
        self.with_dirs(|dirs| {
            dirs.entry(key(path)).or_default().fail_after =
                Some((n, OsError::win32(code, format!("broke {code}"))));
        });
        Arc::clone(self)
    }

    pub fn slow(self: &Arc<Self>, path: &str, per_entry: Duration) -> Arc<Self> {
        self.with_dirs(|dirs| dirs.entry(key(path)).or_default().delay_per_entry = per_entry);
        Arc::clone(self)
    }

    /// Generate `dirs` subdirectories each with `files_per_dir` files under `root`.
    pub fn bulk(
        self: &Arc<Self>,
        root: &str,
        dirs: usize,
        files_per_dir: usize,
        size: u64,
    ) -> Arc<Self> {
        for d in 0..dirs {
            let dir = format!("{root}\\d{d:04}");
            self.dir(&dir);
            for f in 0..files_per_dir {
                self.file(&format!("{dir}\\f{f:04}.bin"), size);
            }
        }
        Arc::clone(self)
    }
}

pub fn raw(name: &str, attributes: u32, size: u64, tag: u32) -> RawEntry {
    RawEntry {
        name_wide: name.encode_utf16().collect(),
        name: name.to_string(),
        attributes,
        size,
        // 2020-01-01T00:00:00Z as FILETIME.
        created_filetime: 132_223_104_000_000_000,
        modified_filetime: 132_223_104_000_000_000 + 10_000 * 1_000,
        reserved0: tag,
    }
}

struct FakeIter {
    entries: std::vec::IntoIter<RawEntry>,
    yielded: usize,
    fail_after: Option<(usize, OsError)>,
    delay: Duration,
}

impl DirIter for FakeIter {
    fn next_entry(&mut self) -> Result<Option<RawEntry>, OsError> {
        if let Some((n, err)) = &self.fail_after {
            if self.yielded >= *n {
                return Err(err.clone());
            }
        }
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.yielded += 1;
        Ok(self.entries.next())
    }
}

impl DirectoryLister for FakeFs {
    fn open_dir(&self, dir: &WinPath) -> Result<Box<dyn DirIter + '_>, OsError> {
        self.opens.fetch_add(1, Ordering::Relaxed);
        let found = self.with_dirs(|dirs| dirs.get(&dir.cycle_key()).cloned());
        let Some(d) = found else {
            return Err(OsError::win32(PATH_NOT_FOUND, "no such directory"));
        };
        if let Some(err) = d.open_error {
            return Err(err);
        }
        // Real listings always include the dot entries.
        let mut entries = vec![
            raw(".", FILE_ATTRIBUTE_DIRECTORY, 0, 0),
            raw("..", FILE_ATTRIBUTE_DIRECTORY, 0, 0),
        ];
        entries.extend(d.entries);
        Ok(Box::new(FakeIter {
            entries: entries.into_iter(),
            yielded: 0,
            fail_after: d.fail_after,
            delay: d.delay_per_entry,
        }))
    }

    fn stat(&self, path: &WinPath) -> Result<RawEntry, OsError> {
        let exists = self.with_dirs(|dirs| dirs.contains_key(&path.cycle_key()));
        if exists {
            Ok(raw("", FILE_ATTRIBUTE_DIRECTORY, 0, 0))
        } else {
            Err(OsError::win32(PATH_NOT_FOUND, "no such directory"))
        }
    }

    fn final_path(&self, dir: &WinPath) -> Result<WinPath, OsError> {
        let found = self.with_dirs(|dirs| dirs.get(&dir.cycle_key()).cloned());
        match found {
            Some(d) => Ok(match d.final_path {
                Some(target) => WinPath::from_internal(&target),
                None => dir.clone(),
            }),
            None => Err(OsError::win32(PATH_NOT_FOUND, "no such directory")),
        }
    }

    fn file_info(&self, path: &WinPath, request: FileInfoRequest) -> Result<FileInfo, OsError> {
        self.info_calls.fetch_add(1, Ordering::Relaxed);
        let found = self
            .infos
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&path.cycle_key())
            .cloned();
        match found {
            Some(Ok(mut info)) => {
                if !request.allocated_size {
                    info.allocated_size = None;
                }
                if !request.identity {
                    info.identity = None;
                    info.hard_link_count = None;
                }
                Ok(info)
            }
            Some(Err(err)) => Err(err),
            None => Err(OsError::win32(PATH_NOT_FOUND, "no such file")),
        }
    }
}
