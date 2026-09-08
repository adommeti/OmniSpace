//! Local content hashing (ARCHITECTURE.md §15 stages B–D).
//!
//! Everything here reads files on this machine and returns a digest. Nothing
//! leaves the process: the engine stores hashes, and only ever after the user
//! explicitly started a run (SECURITY_AND_PRIVACY.md).
//!
//! Every read is revalidated against the size and modification time the scan
//! recorded, and again after the digest is produced. A file that moved
//! underneath the run is reported as changed, never matched.

use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::domain::{CancellationToken, DuplicateFailureKind};

/// Why one file could not contribute a hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashFailure {
    pub kind: DuplicateFailureKind,
    pub os_code: Option<i32>,
    pub message: String,
    /// Bytes read before the failure; still charged to the run.
    pub bytes_read: u64,
}

impl HashFailure {
    fn changed(message: impl Into<String>, bytes_read: u64) -> Self {
        Self {
            kind: DuplicateFailureKind::Changed,
            os_code: None,
            message: message.into(),
            bytes_read,
        }
    }

    fn io(err: &std::io::Error, bytes_read: u64) -> Self {
        let kind = match err.kind() {
            std::io::ErrorKind::NotFound => DuplicateFailureKind::Missing,
            std::io::ErrorKind::PermissionDenied => DuplicateFailureKind::Inaccessible,
            _ => DuplicateFailureKind::ReadError,
        };
        Self {
            kind,
            os_code: err.raw_os_error(),
            message: err.to_string(),
            bytes_read,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashOutcome {
    /// Lower-case hex digest.
    pub digest: String,
    pub bytes_read: u64,
}

/// What the scan believed about a file, used to detect drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expected {
    pub size: u64,
    /// Unix milliseconds, when the scan recorded one.
    pub modified_at: Option<i64>,
}

/// Cancelling mid-file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cancelled {
    pub bytes_read: u64,
}

pub type HashResult = Result<Result<HashOutcome, HashFailure>, Cancelled>;

/// Which file of a stage-D pair failed. `Left` is the reference the class is
/// compared against; `Right` is the member being checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// `Ok(Ok((equal, bytes_read)))` on a completed comparison, `Ok(Err((side,
/// failure)))` naming which file broke, or `Err(cancelled)`.
pub type CompareResult = Result<Result<(bool, u64), (Side, HashFailure)>, Cancelled>;

/// Stage B: digest the first and last `block` bytes. Two files that differ
/// anywhere in those windows are proven different without reading the middle.
///
/// The digest covers the size and both windows, so a short file can never
/// collide with the head of a long one.
pub fn fingerprint(
    path: &Path,
    expected: Expected,
    block: usize,
    buf: &mut [u8],
    cancel: &CancellationToken,
) -> HashResult {
    hash_file(path, expected, buf, cancel, |file, size, hasher, buf| {
        let block = block.min(buf.len()) as u64;
        let mut read = 0u64;
        read += copy_window(file, 0, block.min(size), hasher, buf)?;
        if size > block * 2 {
            read += copy_window(file, size - block, block, hasher, buf)?;
        }
        Ok(read)
    })
}

/// Stage C: full cryptographic digest of the whole file.
pub fn content_hash(
    path: &Path,
    expected: Expected,
    buf: &mut [u8],
    cancel: &CancellationToken,
) -> HashResult {
    hash_file(path, expected, buf, cancel, |file, _size, hasher, buf| {
        let mut read = 0u64;
        loop {
            let n = file.read(buf).map_err(HashIo)?;
            if n == 0 {
                return Ok(read);
            }
            hasher.update(&buf[..n]);
            read += n as u64;
        }
    })
}

/// Stage D: compare two files byte for byte. Returns `Ok(true)` only when both
/// were read to the end and every byte matched.
pub fn bytes_equal(
    left: &Path,
    left_expected: Expected,
    right: &Path,
    right_expected: Expected,
    buffer_bytes: usize,
    cancel: &CancellationToken,
) -> CompareResult {
    let mut read = 0u64;
    // Each file is validated against what the scan recorded for *it*: two
    // copies of the same bytes are equal in size but not in modification time.
    let (mut a, meta_a) = match open_validated(left, left_expected, read) {
        Ok(v) => v,
        Err(e) => return Ok(Err((Side::Left, e))),
    };
    let (mut b, meta_b) = match open_validated(right, right_expected, read) {
        Ok(v) => v,
        Err(e) => return Ok(Err((Side::Right, e))),
    };
    let cap = buffer_bytes.clamp(4 * 1024, 8 * 1024 * 1024);
    let mut buf_a = vec![0u8; cap];
    let mut buf_b = vec![0u8; cap];
    let equal = loop {
        if cancel.is_cancelled() {
            return Err(Cancelled { bytes_read: read });
        }
        let na = match a.read(&mut buf_a) {
            Ok(n) => n,
            Err(e) => return Ok(Err((Side::Left, HashFailure::io(&e, read)))),
        };
        let nb = match read_exactly(&mut b, &mut buf_b[..na]) {
            Ok(n) => n,
            Err(e) => return Ok(Err((Side::Right, HashFailure::io(&e, read)))),
        };
        read += (na + nb) as u64;
        if na != nb || buf_a[..na] != buf_b[..nb] {
            break false;
        }
        if na == 0 {
            break true;
        }
    };
    for (file, before, expected, side) in [
        (&a, meta_a, left_expected, Side::Left),
        (&b, meta_b, right_expected, Side::Right),
    ] {
        if let Err(failure) = revalidate(file, before, expected, read) {
            return Ok(Err((side, failure)));
        }
    }
    Ok(Ok((equal, read)))
}

/// Wrapper so the closures can use `?` on IO without naming a private type.
struct HashIo(std::io::Error);

fn hash_file<F>(
    path: &Path,
    expected: Expected,
    buf: &mut [u8],
    cancel: &CancellationToken,
    mut consume: F,
) -> HashResult
where
    F: FnMut(&mut File, u64, &mut Sha256, &mut [u8]) -> Result<u64, HashIo>,
{
    if cancel.is_cancelled() {
        return Err(Cancelled { bytes_read: 0 });
    }
    let (mut file, before) = match open_validated(path, expected, 0) {
        Ok(v) => v,
        Err(e) => return Ok(Err(e)),
    };
    let mut hasher = Sha256::new();
    // Bind the digest to the size so a truncated read can never look like a
    // shorter file's full content.
    hasher.update(expected.size.to_le_bytes());
    let read = match consume(&mut file, expected.size, &mut hasher, buf) {
        Ok(read) => read,
        Err(HashIo(e)) => return Ok(Err(HashFailure::io(&e, 0))),
    };
    if cancel.is_cancelled() {
        return Err(Cancelled { bytes_read: read });
    }
    if let Err(failure) = revalidate(&file, before, expected, read) {
        return Ok(Err(failure));
    }
    Ok(Ok(HashOutcome {
        digest: hex(hasher.finalize().as_slice()),
        bytes_read: read,
    }))
}

/// Open and check the file still looks like what the scan indexed.
fn open_validated(
    path: &Path,
    expected: Expected,
    bytes_read: u64,
) -> Result<(File, Metadata), HashFailure> {
    let file = File::open(path).map_err(|e| HashFailure::io(&e, bytes_read))?;
    let meta = file
        .metadata()
        .map_err(|e| HashFailure::io(&e, bytes_read))?;
    if !meta.is_file() {
        return Err(HashFailure::changed(
            "The path is no longer a regular file",
            bytes_read,
        ));
    }
    if meta.len() != expected.size {
        return Err(HashFailure::changed(
            format!(
                "Size changed since the scan: indexed {} bytes, found {}",
                expected.size,
                meta.len()
            ),
            bytes_read,
        ));
    }
    if let (Some(indexed), Some(current)) = (expected.modified_at, modified_ms(&meta)) {
        if indexed != current {
            return Err(HashFailure::changed(
                "Modification time changed since the scan",
                bytes_read,
            ));
        }
    }
    Ok((file, meta))
}

/// Re-check after the read: a file rewritten while we streamed it must not be
/// accepted into a group.
fn revalidate(
    file: &File,
    before: Metadata,
    expected: Expected,
    bytes_read: u64,
) -> Result<(), HashFailure> {
    let after = file
        .metadata()
        .map_err(|e| HashFailure::io(&e, bytes_read))?;
    if after.len() != expected.size {
        return Err(HashFailure::changed(
            "Size changed while the file was being read",
            bytes_read,
        ));
    }
    if modified_ms(&before) != modified_ms(&after) {
        return Err(HashFailure::changed(
            "Modification time changed while the file was being read",
            bytes_read,
        ));
    }
    Ok(())
}

fn copy_window(
    file: &mut File,
    offset: u64,
    len: u64,
    hasher: &mut Sha256,
    buf: &mut [u8],
) -> Result<u64, HashIo> {
    file.seek(SeekFrom::Start(offset)).map_err(HashIo)?;
    let mut remaining = len;
    let mut read = 0u64;
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = read_exactly(file, &mut buf[..want]).map_err(HashIo)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        read += n as u64;
        remaining -= n as u64;
    }
    Ok(read)
}

/// `Read::read` may return short reads; fill the slice or stop at EOF.
fn read_exactly(file: &mut File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

/// Unix milliseconds, or `None` when the platform will not say.
fn modified_ms(meta: &Metadata) -> Option<i64> {
    let modified = meta.modified().ok()?;
    match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).ok(),
        Err(e) => i64::try_from(e.duration().as_millis()).ok().map(|ms| -ms),
    }
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        let mut f = File::create(&path).unwrap();
        f.write_all(bytes).unwrap();
        f.sync_all().unwrap();
        path
    }

    fn buffer() -> Vec<u8> {
        vec![0u8; 64 * 1024]
    }

    fn expected(path: &Path) -> Expected {
        let meta = std::fs::metadata(path).unwrap();
        Expected {
            size: meta.len(),
            modified_at: modified_ms(&meta),
        }
    }

    #[test]
    fn identical_contents_hash_alike_and_different_ones_do_not() {
        let tmp = tempfile::tempdir().unwrap();
        let a = write(tmp.path(), "a.bin", b"the same bytes");
        let b = write(tmp.path(), "b.bin", b"the same bytes");
        let c = write(tmp.path(), "c.bin", b"other bytes!!!");
        let token = CancellationToken::new();
        let ha = content_hash(&a, expected(&a), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        let hb = content_hash(&b, expected(&b), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        let hc = content_hash(&c, expected(&c), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        assert_eq!(ha.digest, hb.digest);
        assert_ne!(ha.digest, hc.digest);
        assert_eq!(ha.bytes_read, 14);
        assert_eq!(ha.digest.len(), 64);
    }

    #[test]
    fn same_size_different_content_never_matches() {
        let tmp = tempfile::tempdir().unwrap();
        let a = write(tmp.path(), "a.bin", &vec![b'a'; 4096]);
        let mut different = vec![b'a'; 4096];
        different[4095] = b'b';
        let b = write(tmp.path(), "b.bin", &different);
        let token = CancellationToken::new();
        let ha = content_hash(&a, expected(&a), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        let hb = content_hash(&b, expected(&b), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        assert_ne!(ha.digest, hb.digest);
    }

    #[test]
    fn fingerprint_samples_head_and_tail_only() {
        let tmp = tempfile::tempdir().unwrap();
        let mut left = vec![b'x'; 64 * 1024];
        let mut right = left.clone();
        // Differ only in the middle: the sample cannot tell them apart, which
        // is exactly why stage B may only *exclude*, never confirm.
        left[32 * 1024] = b'l';
        right[32 * 1024] = b'r';
        let a = write(tmp.path(), "a.bin", &left);
        let b = write(tmp.path(), "b.bin", &right);
        let token = CancellationToken::new();
        let fa = fingerprint(&a, expected(&a), 4096, &mut buffer(), &token)
            .unwrap()
            .unwrap();
        let fb = fingerprint(&b, expected(&b), 4096, &mut buffer(), &token)
            .unwrap()
            .unwrap();
        assert_eq!(fa.digest, fb.digest);
        assert_eq!(fa.bytes_read, 8192, "head + tail only");
        // The full hash does tell them apart.
        let ha = content_hash(&a, expected(&a), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        let hb = content_hash(&b, expected(&b), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        assert_ne!(ha.digest, hb.digest);

        // Tail difference is caught by the sample.
        let mut tail = left.clone();
        tail[64 * 1024 - 1] = b'z';
        let c = write(tmp.path(), "c.bin", &tail);
        let fc = fingerprint(&c, expected(&c), 4096, &mut buffer(), &token)
            .unwrap()
            .unwrap();
        assert_ne!(fa.digest, fc.digest);
    }

    #[test]
    fn size_is_bound_into_the_digest() {
        let tmp = tempfile::tempdir().unwrap();
        let a = write(tmp.path(), "a.bin", b"abc");
        let token = CancellationToken::new();
        let real = content_hash(&a, expected(&a), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        let lying = Expected {
            size: 3,
            modified_at: None,
        };
        assert_eq!(
            content_hash(&a, lying, &mut buffer(), &token)
                .unwrap()
                .unwrap()
                .digest,
            real.digest
        );
        // A file of a different size can never share the digest even if the
        // bytes hashed happened to be equal.
        let b = write(tmp.path(), "b.bin", b"abc\0");
        let hb = content_hash(&b, expected(&b), &mut buffer(), &token)
            .unwrap()
            .unwrap();
        assert_ne!(real.digest, hb.digest);
    }

    #[test]
    fn a_file_that_changed_since_the_scan_is_reported_not_matched() {
        let tmp = tempfile::tempdir().unwrap();
        let a = write(tmp.path(), "a.bin", b"original");
        let stale = Expected {
            size: 99,
            modified_at: None,
        };
        let token = CancellationToken::new();
        let failure = content_hash(&a, stale, &mut buffer(), &token)
            .unwrap()
            .unwrap_err();
        assert_eq!(failure.kind, DuplicateFailureKind::Changed);
        assert!(failure.message.contains("Size changed"));

        let wrong_time = Expected {
            size: 8,
            modified_at: Some(0),
        };
        let failure = content_hash(&a, wrong_time, &mut buffer(), &token)
            .unwrap()
            .unwrap_err();
        assert_eq!(failure.kind, DuplicateFailureKind::Changed);
    }

    #[test]
    fn missing_files_are_reported_with_their_os_code() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("gone.bin");
        let token = CancellationToken::new();
        let failure = content_hash(
            &missing,
            Expected {
                size: 1,
                modified_at: None,
            },
            &mut buffer(),
            &token,
        )
        .unwrap()
        .unwrap_err();
        assert_eq!(failure.kind, DuplicateFailureKind::Missing);
        assert!(failure.os_code.is_some());
    }

    #[test]
    fn cancellation_stops_before_opening() {
        let tmp = tempfile::tempdir().unwrap();
        let a = write(tmp.path(), "a.bin", b"data");
        let token = CancellationToken::new();
        token.cancel();
        assert_eq!(
            content_hash(&a, expected(&a), &mut buffer(), &token).unwrap_err(),
            Cancelled { bytes_read: 0 }
        );
    }

    #[test]
    fn byte_comparison_confirms_and_rejects() {
        let tmp = tempfile::tempdir().unwrap();
        let a = write(tmp.path(), "a.bin", &vec![7u8; 10_000]);
        let b = write(tmp.path(), "b.bin", &vec![7u8; 10_000]);
        let mut other = vec![7u8; 10_000];
        other[9_999] = 8;
        let c = write(tmp.path(), "c.bin", &other);
        let token = CancellationToken::new();
        let (equal, read) = bytes_equal(&a, expected(&a), &b, expected(&b), 4096, &token)
            .unwrap()
            .unwrap();
        assert!(equal);
        assert_eq!(read, 2 * 10_000, "both files read in full");
        let (equal, _) = bytes_equal(&a, expected(&a), &c, expected(&c), 4096, &token)
            .unwrap()
            .unwrap();
        assert!(!equal);

        // A stale expectation for either side is a change, not a match.
        let stale = Expected {
            size: 10_000,
            modified_at: Some(0),
        };
        let (side, failure) = bytes_equal(&a, stale, &b, expected(&b), 4096, &token)
            .unwrap()
            .unwrap_err();
        assert_eq!(side, Side::Left);
        assert_eq!(failure.kind, DuplicateFailureKind::Changed);
    }

    #[test]
    fn byte_comparison_names_the_side_that_failed() {
        let tmp = tempfile::tempdir().unwrap();
        let a = write(tmp.path(), "a.bin", &vec![7u8; 10_000]);
        let b = write(tmp.path(), "b.bin", &vec![7u8; 10_000]);
        let missing = tmp.path().join("gone.bin");
        let token = CancellationToken::new();

        // A missing reference is blamed on the left side, not the member.
        let (side, failure) = bytes_equal(&missing, expected(&a), &b, expected(&b), 4096, &token)
            .unwrap()
            .unwrap_err();
        assert_eq!(side, Side::Left);
        assert_eq!(failure.kind, DuplicateFailureKind::Missing);

        // A missing member is blamed on the right side.
        let (side, failure) = bytes_equal(&a, expected(&a), &missing, expected(&b), 4096, &token)
            .unwrap()
            .unwrap_err();
        assert_eq!(side, Side::Right);
        assert_eq!(failure.kind, DuplicateFailureKind::Missing);

        // A stale expectation for the right side is named Right.
        let stale = Expected {
            size: 10_000,
            modified_at: Some(0),
        };
        let (side, failure) = bytes_equal(&a, expected(&a), &b, stale, 4096, &token)
            .unwrap()
            .unwrap_err();
        assert_eq!(side, Side::Right);
        assert_eq!(failure.kind, DuplicateFailureKind::Changed);

        // And for the left side, named Left.
        let (side, failure) = bytes_equal(&a, stale, &b, expected(&b), 4096, &token)
            .unwrap()
            .unwrap_err();
        assert_eq!(side, Side::Left);
        assert_eq!(failure.kind, DuplicateFailureKind::Changed);
    }

    #[test]
    fn a_file_rewritten_while_it_is_read_is_rejected_after_the_fact() {
        // The post-read check is what makes a mid-hash rewrite safe: the bytes
        // we digested are no longer the bytes on disk, so the digest is void.
        let tmp = tempfile::tempdir().unwrap();
        let path = write(tmp.path(), "a.bin", b"original bytes");
        let file = File::open(&path).unwrap();
        let before = file.metadata().unwrap();
        let exp = Expected {
            size: 14,
            modified_at: None,
        };
        assert!(revalidate(&file, before.clone(), exp, 0).is_ok());

        // Same length, new contents: only the timestamp gives it away.
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::write(&path, b"replaced bytes").unwrap();
        let failure = revalidate(&file, before.clone(), exp, 7).unwrap_err();
        assert_eq!(failure.kind, DuplicateFailureKind::Changed);
        assert_eq!(
            failure.bytes_read, 7,
            "the read is still charged to the run"
        );

        // Truncated mid-read: caught on length alone.
        std::fs::write(&path, b"short").unwrap();
        let failure = revalidate(&file, before, exp, 0).unwrap_err();
        assert_eq!(failure.kind, DuplicateFailureKind::Changed);
        assert!(failure.message.contains("Size changed"));
    }

    #[test]
    fn hex_is_lower_case_and_padded() {
        assert_eq!(hex(&[0x00, 0x0f, 0xff]), "000fff");
    }
}
