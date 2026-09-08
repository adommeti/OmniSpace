//! The portable filesystem backend and the mutation seam.
//!
//! Every mutation in OmniSpace goes through [`FileMutator`]. There are two
//! implementations: this one, built on `std::fs`, and the Windows Shell one in
//! [`super::windows`] which uses `IFileOperation` so local copy/move/rename
//! and the Recycle Bin behave the way Explorer does (ARCHITECTURE.md §16).
//!
//! No implementation ever builds a shell command string, and none of them
//! turns a failed recycle into a delete.

use std::fs;
use std::path::{Path, PathBuf};

use crate::domain::{CancellationToken, ItemIssue};

use super::validate::Rejection;

/// Buffer for the copy loop. Big enough to keep the syscall count sane,
/// small enough that a worker's working set stays flat.
const COPY_BUFFER: usize = 1024 * 1024;

/// Mutations the service is allowed to perform. Deliberately closed: there is
/// no "run this" and no generic escape hatch.
pub trait FileMutator: Send + Sync {
    /// Copy a file or a whole directory to an exact destination path.
    fn copy(&self, src: &Path, dst: &Path, cancel: &CancellationToken) -> Result<u64, Rejection>;

    /// Move a file or directory to an exact destination path.
    fn move_to(&self, src: &Path, dst: &Path, cancel: &CancellationToken)
        -> Result<u64, Rejection>;

    /// Rename in place. `dst` is the new path in the same parent.
    fn rename(&self, src: &Path, dst: &Path) -> Result<(), Rejection>;

    /// Send to the OS recycle bin. Implementations that cannot do this return
    /// [`ItemIssue::Unsupported`]; the caller stops. It never becomes a delete.
    fn recycle(&self, src: &Path) -> Result<(), Rejection>;

    /// Permanent, unrecoverable removal.
    fn delete(&self, src: &Path, cancel: &CancellationToken) -> Result<(), Rejection>;

    /// Remove whatever already sits at `dst` so an Overwrite can write over
    /// it. The one step of a collision policy that destroys something, so
    /// the service calls it only after the source's final revalidation.
    /// Defaulted to the portable removal; a test can stand in here.
    fn remove_for_overwrite(&self, dst: &Path) -> Result<(), Rejection> {
        remove_object(dst)
    }

    /// Whether [`FileMutator::recycle`] can work on this platform at all. The
    /// UI uses it to hide an option rather than offer one that always fails.
    fn supports_recycle(&self) -> bool;

    /// Short name for the journal and diagnostics.
    fn name(&self) -> &'static str;
}

/// `std::fs` backend: correct everywhere, and the only backend off Windows.
#[derive(Debug, Default, Clone, Copy)]
pub struct StdMutator;

impl FileMutator for StdMutator {
    fn copy(&self, src: &Path, dst: &Path, cancel: &CancellationToken) -> Result<u64, Rejection> {
        ensure_parent(dst)?;
        copy_object(src, dst, cancel)
    }

    fn move_to(
        &self,
        src: &Path,
        dst: &Path,
        cancel: &CancellationToken,
    ) -> Result<u64, Rejection> {
        ensure_parent(dst)?;
        // Same volume: one atomic rename, nothing copied.
        match fs::rename(src, dst) {
            Ok(()) => Ok(0),
            Err(err) if is_cross_device(&err) => move_across_volumes(src, dst, cancel),
            Err(err) => Err(Rejection::io(&err)),
        }
    }

    fn rename(&self, src: &Path, dst: &Path) -> Result<(), Rejection> {
        fs::rename(src, dst).map_err(|e| Rejection::io(&e))
    }

    fn recycle(&self, _src: &Path) -> Result<(), Rejection> {
        Err(Rejection {
            issue: ItemIssue::Unsupported,
            os_code: None,
            message: "This platform has no recycle bin OmniSpace can use".into(),
        })
    }

    fn delete(&self, src: &Path, cancel: &CancellationToken) -> Result<(), Rejection> {
        if cancel.is_cancelled() {
            return Err(Rejection {
                issue: ItemIssue::Cancelled,
                os_code: None,
                message: "Cancelled".into(),
            });
        }
        remove_object(src)
    }

    fn supports_recycle(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "std"
    }
}

/// The cross-volume half of a move: copy, verify the copy landed, then remove
/// the source. A failed copy leaves the original untouched. A copy that landed
/// but whose original then refused to go is *not* an ordinary IO failure: the
/// user now has two copies, and the destination one is kept -- it is their
/// data -- so the rejection says exactly that and names both paths.
fn move_across_volumes(
    src: &Path,
    dst: &Path,
    cancel: &CancellationToken,
) -> Result<u64, Rejection> {
    let bytes = copy_object(src, dst, cancel)?;
    if cancel.is_cancelled() {
        // The original is still in place, so the copy that just landed is
        // the only thing a cancel could leave behind; remove it so Cancelled
        // means nothing moved.
        let _ = remove_object(dst);
        return Err(Rejection {
            issue: ItemIssue::Cancelled,
            os_code: None,
            message: "Cancelled before the original was removed".into(),
        });
    }
    remove_object(src).map_err(|removal| Rejection {
        issue: ItemIssue::CopiedNotRemoved,
        os_code: removal.os_code,
        message: format!(
            "Copied to {} but the original at {} could not be removed ({}); both now exist",
            dst.display(),
            src.display(),
            removal.message
        ),
    })?;
    Ok(bytes)
}

/// Create the destination's parent directory chain if it is missing.
pub fn ensure_parent(dst: &Path) -> Result<(), Rejection> {
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| Rejection::io(&e))?;
        }
    }
    Ok(())
}

/// Copy a file or a directory tree. Returns the bytes written.
pub fn copy_object(src: &Path, dst: &Path, cancel: &CancellationToken) -> Result<u64, Rejection> {
    let meta = fs::symlink_metadata(src).map_err(|e| Rejection::io(&e))?;
    if meta.is_dir() {
        return copy_tree(src, dst, cancel);
    }
    copy_file(src, dst, cancel)
}

fn copy_file(src: &Path, dst: &Path, cancel: &CancellationToken) -> Result<u64, Rejection> {
    use std::io::{Read, Write};

    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let mut input = fs::File::open(src).map_err(|e| Rejection::io(&e))?;
    // `create_new` (O_CREAT|O_EXCL), not `create`: the caller has already
    // decided this destination should not exist (a fresh path, or one it just
    // removed for Overwrite). If something exists there anyway -- including a
    // symlink planted in the gap between that decision and this open -- the
    // open fails instead of writing through it.
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| Rejection::io(&e))?;
    let mut buf = vec![0u8; COPY_BUFFER];
    let mut written = 0u64;
    loop {
        if cancel.is_cancelled() {
            // A cancelled copy leaves no half file behind pretending to be one.
            drop(output);
            let _ = fs::remove_file(dst);
            return Err(cancelled());
        }
        let read = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Rejection::io(&e)),
        };
        output
            .write_all(&buf[..read])
            .map_err(|e| Rejection::io(&e))?;
        written += read as u64;
    }
    output.flush().map_err(|e| Rejection::io(&e))?;
    // Carry the source's permissions across; timestamps are left to the
    // platform, which is what `Move` preserves anyway.
    if let Ok(meta) = fs::metadata(src) {
        let _ = fs::set_permissions(dst, meta.permissions());
    }
    Ok(written)
}

/// Copy a directory tree. The root is created with `create_dir`, not
/// `create_dir_all`: the caller has already decided nothing is there (see
/// `copy_file`'s comment on `create_new`), and owning the root is what makes
/// the cancel cleanup below safe -- it only removes a tree this call created.
fn copy_tree(src: &Path, dst: &Path, cancel: &CancellationToken) -> Result<u64, Rejection> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    fs::create_dir(dst).map_err(|e| Rejection::io(&e))?;
    match copy_tree_children(src, dst, cancel) {
        Err(rejection) if rejection.issue == ItemIssue::Cancelled => {
            // Like `copy_file`: a cancelled copy leaves no half tree behind
            // pretending to be one. Only `Cancelled` cleans up -- a Failed
            // item keeps what landed so the user can see it.
            let _ = fs::remove_dir_all(dst);
            Err(rejection)
        }
        other => other,
    }
}

fn copy_tree_children(
    src: &Path,
    dst: &Path,
    cancel: &CancellationToken,
) -> Result<u64, Rejection> {
    let mut written = 0u64;
    // Explicit stack: a deep tree must not put the recursion in ours.
    let mut stack = vec![(PathBuf::from(src), PathBuf::from(dst))];
    while let Some((from, to)) = stack.pop() {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let entries = fs::read_dir(&from).map_err(|e| Rejection::io(&e))?;
        for entry in entries {
            let entry = entry.map_err(|e| Rejection::io(&e))?;
            let file_type = entry.file_type().map_err(|e| Rejection::io(&e))?;
            let target = to.join(entry.file_name());
            if file_type.is_dir() {
                fs::create_dir_all(&target).map_err(|e| Rejection::io(&e))?;
                stack.push((entry.path(), target));
            } else if file_type.is_file() {
                written += copy_file(&entry.path(), &target, cancel)?;
            }
            // Links inside a tree are neither followed nor recreated: a copy
            // that silently resolves a link is not the tree the user saw.
        }
    }
    Ok(written)
}

/// Remove a file or a whole directory tree.
pub fn remove_object(path: &Path) -> Result<(), Rejection> {
    let meta = fs::symlink_metadata(path).map_err(|e| Rejection::io(&e))?;
    let result = if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    result.map_err(|e| Rejection::io(&e))
}

/// `report.txt` → `report (2).txt`, then `(3)`, … Used only when the user
/// chose to keep both; never applied on their behalf.
pub fn unique_destination(dst: &Path) -> PathBuf {
    if !dst.exists() {
        return dst.to_path_buf();
    }
    let parent = dst.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = dst
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = dst.extension().map(|s| s.to_string_lossy().into_owned());
    for n in 2..10_000u32 {
        let name = match &ext {
            Some(ext) => format!("{stem} ({n}).{ext}"),
            None => format!("{stem} ({n})"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    // Effectively unreachable; falling back to the original means the caller
    // reports a collision rather than writing somewhere unpredictable.
    dst.to_path_buf()
}

/// Is `descendant` inside `ancestor` (or the same path)? Guards moving a
/// folder into itself, which otherwise recurses until the disk fills.
pub fn is_same_or_inside(ancestor: &Path, descendant: &Path) -> bool {
    let a = normalise(ancestor);
    let d = normalise(descendant);
    d == a || d.starts_with(&a)
}

fn normalise(path: &Path) -> PathBuf {
    // Case-insensitive on Windows; comparing raw components there would let
    // `C:\Data` and `c:\data` look like different trees.
    if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase().replace('/', "\\"))
    } else {
        path.to_path_buf()
    }
}

fn cancelled() -> Rejection {
    Rejection {
        issue: ItemIssue::Cancelled,
        os_code: None,
        message: "Cancelled".into(),
    }
}

fn is_cross_device(err: &std::io::Error) -> bool {
    // EXDEV on Unix, ERROR_NOT_SAME_DEVICE on Windows.
    matches!(err.raw_os_error(), Some(18) if cfg!(unix))
        || matches!(err.raw_os_error(), Some(17) if cfg!(windows))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn token() -> CancellationToken {
        CancellationToken::new()
    }

    #[test]
    fn copying_a_file_writes_the_same_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.bin");
        let dst = tmp.path().join("out").join("a.bin");
        fs::write(&src, b"hello world").unwrap();
        let bytes = StdMutator.copy(&src, &dst, &token()).unwrap();
        assert_eq!(bytes, 11);
        assert_eq!(fs::read(&dst).unwrap(), b"hello world");
        assert!(src.exists(), "a copy leaves the original alone");
    }

    #[test]
    fn copying_a_tree_recreates_it() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        fs::create_dir_all(src.join("a/b")).unwrap();
        fs::write(src.join("a/one.txt"), b"1").unwrap();
        fs::write(src.join("a/b/two.txt"), b"22").unwrap();
        let dst = tmp.path().join("copy");
        let bytes = StdMutator.copy(&src, &dst, &token()).unwrap();
        assert_eq!(bytes, 3);
        assert_eq!(fs::read(dst.join("a/one.txt")).unwrap(), b"1");
        assert_eq!(fs::read(dst.join("a/b/two.txt")).unwrap(), b"22");
    }

    #[test]
    fn moving_within_a_volume_leaves_nothing_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.bin");
        let dst = tmp.path().join("sub").join("a.bin");
        fs::write(&src, b"x").unwrap();
        StdMutator.move_to(&src, &dst, &token()).unwrap();
        assert!(!src.exists());
        assert!(dst.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_whose_original_will_not_go_is_reported_as_such_and_kept() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        fs::create_dir(&locked).unwrap();
        let src = locked.join("a.bin");
        fs::write(&src, b"payload").unwrap();
        // A read-only parent makes the unlink fail after the copy succeeded.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let dst = tmp.path().join("a-moved.bin");

        let result = move_across_volumes(&src, &dst, &token());

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        let rejection = result.expect_err("the move must not report success");
        assert_eq!(rejection.issue, ItemIssue::CopiedNotRemoved);
        assert!(rejection.message.contains(&dst.display().to_string()));
        assert!(rejection.message.contains(&src.display().to_string()));
        assert_eq!(fs::read(&dst).unwrap(), b"payload", "the copy is kept");
        assert!(src.exists(), "the original is still there too");
    }

    #[test]
    fn recycling_is_refused_rather_than_downgraded() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.bin");
        fs::write(&path, b"x").unwrap();
        let rejection = StdMutator.recycle(&path).unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Unsupported);
        assert!(path.exists(), "a refused recycle deletes nothing");
    }

    #[test]
    fn a_cancelled_copy_leaves_no_partial_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.bin");
        let dst = tmp.path().join("a-copy.bin");
        fs::write(&src, vec![b'x'; 4 * 1024 * 1024]).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        let rejection = StdMutator.copy(&src, &dst, &cancel).unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Cancelled);
        assert!(!dst.exists());
        assert!(src.exists());
    }

    #[test]
    fn a_cancelled_tree_copy_leaves_no_partial_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        fs::create_dir_all(src.join("a/b")).unwrap();
        fs::write(src.join("a/one.txt"), b"1").unwrap();
        fs::write(src.join("a/b/two.txt"), b"22").unwrap();
        let dst = tmp.path().join("copy");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let rejection = StdMutator.copy(&src, &dst, &cancel).unwrap_err();
        assert_eq!(rejection.issue, ItemIssue::Cancelled);
        assert!(
            !dst.exists(),
            "a cancelled tree copy leaves nothing at the destination"
        );
        assert!(src.join("a/b/two.txt").exists(), "the source is untouched");
    }

    #[cfg(unix)]
    #[test]
    fn copying_refuses_to_write_through_a_symlink_planted_at_the_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.bin");
        fs::write(&src, b"payload").unwrap();
        let real_target = tmp.path().join("secret.txt");
        fs::write(&real_target, b"do not overwrite me").unwrap();
        let dst = tmp.path().join("a-copy.bin");
        std::os::unix::fs::symlink(&real_target, &dst).unwrap();

        let result = StdMutator.copy(&src, &dst, &token());
        assert!(
            result.is_err(),
            "a destination occupied by a symlink must be refused, not followed"
        );
        assert_eq!(
            fs::read(&real_target).unwrap(),
            b"do not overwrite me",
            "the symlink's target must be untouched"
        );
    }

    #[test]
    fn keep_both_suffixes_until_the_name_is_free() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("report.txt");
        fs::write(&a, b"1").unwrap();
        let second = unique_destination(&a);
        assert_eq!(second.file_name().unwrap(), "report (2).txt");
        fs::write(&second, b"2").unwrap();
        assert_eq!(
            unique_destination(&a).file_name().unwrap(),
            "report (3).txt"
        );
        let free = tmp.path().join("free.txt");
        assert_eq!(unique_destination(&free), free);
    }

    #[test]
    fn a_folder_is_never_moved_into_itself() {
        assert!(is_same_or_inside(
            Path::new("/data/x"),
            Path::new("/data/x/y")
        ));
        assert!(is_same_or_inside(
            Path::new("/data/x"),
            Path::new("/data/x")
        ));
        assert!(!is_same_or_inside(
            Path::new("/data/x"),
            Path::new("/data/z")
        ));
    }

    #[test]
    fn deleting_removes_files_and_trees() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.bin");
        fs::write(&file, b"x").unwrap();
        StdMutator.delete(&file, &token()).unwrap();
        assert!(!file.exists());

        let dir = tmp.path().join("tree/inner");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("f.txt"), b"x").unwrap();
        StdMutator
            .delete(&tmp.path().join("tree"), &token())
            .unwrap();
        assert!(!tmp.path().join("tree").exists());
    }
}
