//! The Windows implementation of [`PrivilegedFs`] (ADR-015 decision 7).
//!
//! Every function here follows the same shape: **open a handle, then ask the
//! kernel what it opened**. Nothing in this module inspects a path string to
//! decide whether an operation is allowed, because the string-to-object mapping
//! is many-to-one and mutable — `C:\a\b`, `\\?\C:\a\b`, `\??\C:\a\b`,
//! `C:\a\PROGRA~1\b` and `C:\a\b::$DATA` can all reach the same or a substituted
//! object, and any component can become a junction between a check and an open.
//! That gap is where the known arbitrary-delete-as-SYSTEM bugs live, and it is
//! not closeable in a string checker. The syntactic reject list in
//! [`crate::policy`] runs first and makes the set of strings that reach here
//! small; the authoritative answer is [`Resolved`], which is built entirely from
//! `GetFinalPathNameByHandleW` and `FILE_ID_INFO`.
//!
//! Three details are load-bearing and easy to lose in a refactor:
//!
//! * The root handle is **held for the process's lifetime**. Releasing it after
//!   canonicalisation would let the directory object be replaced underneath a
//!   helper that had already told the user which folder it was authorised for.
//! * Canonicalisation asks for `VOLUME_NAME_GUID`, not `VOLUME_NAME_DOS`. Drive
//!   letters are per-logon-session symbolic links, so the DOS device map an
//!   elevated token sees is not the one the user sees; `FILE_NAME_NORMALIZED` is
//!   also what collapses 8.3 short names, which no hand-rolled normaliser does
//!   reliably.
//! * Every open passes `FILE_FLAG_OPEN_REPARSE_POINT`, so a junction resolves to
//!   the link and [`crate::exec`] can refuse it. Without that flag the kernel
//!   would follow it and the refusal would never fire.
//!
//! Per ADR-011 this file compiles only in the Windows CI job; the dispatcher it
//! serves is exercised on every platform against [`crate::fs::FakeFs`].
#![allow(unsafe_code)]
// `unsafe_code` is denied crate-wide and opted into here for one reason: there
// is no safe Rust way to ask the kernel what a handle actually names. Every
// `unsafe` block below wraps a single documented Win32 call whose pointers are
// stack locals or `Vec` buffers that outlive it, and each carries the SAFETY
// note explaining why. Signatures were read from `windows` 0.62.2.

use std::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES,
    ERROR_PATH_NOT_FOUND, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileBasicInfo, FileIdInfo, FileStandardInfo, FindClose, FindExInfoBasic,
    FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
    FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FIND_FIRST_EX_LARGE_FETCH,
    GETFINALPATHNAMEBYHANDLE_FLAGS, OPEN_EXISTING, SYNCHRONIZE, VOLUME_NAME_GUID, WIN32_FIND_DATAW,
};

use crate::fs::{PrivilegedFs, Resolved};
use crate::protocol::{DirEntry, RefusalCode};

#[cfg(feature = "elevated-writes")]
use windows::Win32::Storage::FileSystem::{
    CopyFileExW, FileDispositionInfoEx, FileRenameInfoEx, SetFileInformationByHandle,
    COPY_FILE_FAIL_IF_EXISTS, DELETE, FILE_DISPOSITION_FLAG_DELETE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS, FILE_RENAME_INFO,
};

/// Access the helper needs to look at an object: list a directory, read its
/// attributes, and wait on the handle. Deliberately no read-data and no
/// write-anything — the helper never opens file contents, and an enumerate-class
/// elevation must not be able to.
const QUERY_ACCESS: u32 = FILE_LIST_DIRECTORY.0 | FILE_READ_ATTRIBUTES.0 | SYNCHRONIZE.0;

/// A directory is opened with `FILE_FLAG_BACKUP_SEMANTICS` (without it
/// `CreateFileW` refuses directories outright) and `FILE_FLAG_OPEN_REPARSE_POINT`
/// (without it a junction is silently followed).
const OPEN_FLAGS: windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES =
    windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(
        FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0,
    );

/// A kernel handle closed exactly once.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful CreateFileW and this is the
        // only place it is closed.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// A find handle closed with `FindClose`.
struct FindHandle(HANDLE);

impl Drop for FindHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful FindFirstFileExW and this is
        // the only place it is closed.
        unsafe {
            let _ = FindClose(self.0);
        }
    }
}

/// The privileged filesystem, backed by kernel handles.
///
/// `root` is `None` until [`PrivilegedFs::pin_root`] succeeds and is never
/// cleared afterwards: holding that handle open is what stops the authorised
/// directory being swapped for another object mid-session.
pub struct WinFs {
    root: Option<OwnedHandle>,
}

impl Default for WinFs {
    fn default() -> Self {
        Self::new()
    }
}

impl WinFs {
    pub fn new() -> Self {
        Self { root: None }
    }
}

/// `Executor` derives `Debug`, and a handle has nothing worth printing — and
/// printing a path here would risk naming something outside the pinned root in a
/// log line.
impl std::fmt::Debug for WinFs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinFs")
            .field("root_pinned", &self.root.is_some())
            .finish()
    }
}

impl PrivilegedFs for WinFs {
    fn pin_root(&mut self, raw: &str) -> Result<Resolved, RefusalCode> {
        let handle = open(raw, QUERY_ACCESS)?;
        let resolved = describe(handle.0)?;
        // Held, not dropped. See the module comment.
        self.root = Some(handle);
        Ok(resolved)
    }

    fn resolve(&self, raw: &str) -> Result<Resolved, RefusalCode> {
        let handle = open(raw, QUERY_ACCESS)?;
        describe(handle.0)
    }

    fn read_dir(&self, dir: &Resolved, limit: usize) -> Result<(Vec<DirEntry>, bool), RefusalCode> {
        // The pattern is built from `dir.canonical`, which came out of
        // `GetFinalPathNameByHandleW` on a handle this process opened — not from
        // anything the caller sent.
        let pattern = wide_z(&format!(r"{}\*", dir.canonical.trim_end_matches('\\')));
        let mut data = WIN32_FIND_DATAW::default();
        // SAFETY: `pattern` is NUL-terminated and outlives the call; `data` is a
        // valid WIN32_FIND_DATAW out-buffer, which is the layout FindExInfoBasic
        // writes; no search filter accompanies FindExSearchNameMatch.
        let found = unsafe {
            FindFirstFileExW(
                PCWSTR(pattern.as_ptr()),
                FindExInfoBasic,
                std::ptr::from_mut(&mut data).cast::<c_void>(),
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        let handle = match found {
            Ok(handle) => FindHandle(handle),
            // A directory the kernel says has no entries at all (a volume root
            // has no `.`/`..`) reports ERROR_FILE_NOT_FOUND for the `\*` query.
            Err(err) if win32_code(&err) == Some(ERROR_FILE_NOT_FOUND.0) => {
                return Ok((Vec::new(), false))
            }
            Err(err) => return Err(refusal(&err)),
        };

        let mut entries = Vec::new();
        let mut truncated = false;
        let mut current = Some(data);
        while let Some(found) = current.take() {
            if let Some(entry) = entry_from(&found) {
                if entries.len() == limit {
                    // More children existed than the caller's ceiling allowed.
                    // Reported rather than split across frames, which keeps the
                    // one-request-one-response rule in `state` intact.
                    truncated = true;
                    break;
                }
                entries.push(entry);
            }
            let mut next = WIN32_FIND_DATAW::default();
            // SAFETY: `handle` is a live find handle owned by this scope and
            // `next` is a valid, writable WIN32_FIND_DATAW for the call.
            match unsafe { FindNextFileW(handle.0, &mut next) } {
                Ok(()) => current = Some(next),
                Err(err) if win32_code(&err) == Some(ERROR_NO_MORE_FILES.0) => break,
                Err(err) => return Err(refusal(&err)),
            }
        }
        Ok((entries, truncated))
    }

    /// `FileDispositionInfoEx` with `POSIX_SEMANTICS` unlinks the name
    /// immediately instead of deferring until the last handle closes, so the
    /// name is gone when the response is written rather than at some later
    /// moment the app cannot observe. Acting on a handle rather than a path is
    /// what makes the identity re-check below meaningful.
    #[cfg(feature = "elevated-writes")]
    fn delete(&self, target: &Resolved) -> Result<(), RefusalCode> {
        let handle = reopen_verified(target, DELETE.0)?;
        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
                FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0,
            ),
        };
        // SAFETY: `handle` is open with DELETE access; `info` is a valid
        // FILE_DISPOSITION_INFO_EX of exactly the size passed, matching the
        // FileDispositionInfoEx class.
        unsafe {
            SetFileInformationByHandle(
                handle.0,
                FileDispositionInfoEx,
                std::ptr::from_ref(&info).cast::<c_void>(),
                std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
            )
        }
        .map_err(|err| refusal(&err))
    }

    /// Rename within the same directory: `RootDirectory` stays null and
    /// `FileName` is the bare name, which the kernel resolves relative to the
    /// renamed object's own parent. There is no replace-if-exists flag — an
    /// elevated rename must never silently destroy a second file.
    #[cfg(feature = "elevated-writes")]
    fn rename(&self, target: &Resolved, new_name: &str) -> Result<(), RefusalCode> {
        let handle = reopen_verified(target, DELETE.0)?;
        let info = rename_info(HANDLE(std::ptr::null_mut()), new_name);
        set_rename(handle.0, &info)
    }

    /// Move by handle-relative rename: `RootDirectory` is a handle to the
    /// already-validated destination directory and `FileName` is a bare name, so
    /// the destination is never a path this code assembled and re-parsed. That
    /// is the single choice that stops `move` being an arbitrary-write
    /// primitive (ADR-015 decision 10).
    #[cfg(feature = "elevated-writes")]
    fn move_into(
        &self,
        target: &Resolved,
        dest_dir: &Resolved,
        dest_name: &str,
    ) -> Result<(), RefusalCode> {
        let handle = reopen_verified(target, DELETE.0)?;
        let dir = reopen_verified(dest_dir, QUERY_ACCESS)?;
        let info = rename_info(dir.0, dest_name);
        set_rename(handle.0, &info)
    }

    /// The one verb that cannot be expressed against handles: Win32 has no
    /// handle-based file copy. `CopyFileExW` re-parses both names, so the
    /// residual race is recorded rather than hidden — both strings are canonical
    /// volume-GUID forms the kernel produced for objects whose identity was just
    /// re-verified, and `COPY_FILE_FAIL_IF_EXISTS` means the worst outcome of a
    /// lost race is a refusal rather than an overwrite.
    #[cfg(feature = "elevated-writes")]
    fn copy_into(
        &self,
        target: &Resolved,
        dest_dir: &Resolved,
        dest_name: &str,
    ) -> Result<(), RefusalCode> {
        let _source_pin = reopen_verified(target, QUERY_ACCESS)?;
        let _dest_pin = reopen_verified(dest_dir, QUERY_ACCESS)?;
        let source = wide_z(&target.canonical);
        let destination = wide_z(&format!(
            r"{}\{dest_name}",
            dest_dir.canonical.trim_end_matches('\\')
        ));
        // SAFETY: both strings are NUL-terminated and outlive the call; no
        // progress routine, no context and no cancel flag are supplied.
        unsafe {
            CopyFileExW(
                PCWSTR(source.as_ptr()),
                PCWSTR(destination.as_ptr()),
                None,
                None,
                None,
                COPY_FILE_FAIL_IF_EXISTS,
            )
        }
        .map_err(|err| refusal(&err))
    }
}

// ---------------------------------------------------------------------------
// Opening and describing
// ---------------------------------------------------------------------------

/// Open one path for query, without following a reparse point.
fn open(raw: &str, access: u32) -> Result<OwnedHandle, RefusalCode> {
    let path = wide_z(&extended(raw));
    // SAFETY: `path` is NUL-terminated and outlives the call; every other
    // argument is a plain value or flag documented for CreateFileW, and no
    // security attributes or template handle are supplied.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            access,
            // Every share mode, so an object another process holds open still
            // resolves. Refusing to look at a busy file would turn a scan into
            // a race against unrelated software.
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            OPEN_FLAGS,
            None,
        )
    }
    .map_err(|err| refusal(&err))?;
    Ok(OwnedHandle(handle))
}

/// Ask the kernel what an open handle names. This is the only source of truth
/// in the crate for what a path resolved to.
fn describe(handle: HANDLE) -> Result<Resolved, RefusalCode> {
    let canonical = final_path(handle)?;
    let id: FILE_ID_INFO = query_by_handle(handle, FileIdInfo)?;
    let basic: FILE_BASIC_INFO = query_by_handle(handle, FileBasicInfo)?;
    let standard: FILE_STANDARD_INFO = query_by_handle(handle, FileStandardInfo)?;
    Ok(Resolved {
        canonical,
        is_dir: standard.Directory,
        is_reparse: basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0,
        volume_serial: id.VolumeSerialNumber,
        // The 128-bit id is a byte string, not a number; little-endian keeps a
        // stable ordering between the two halves without claiming either is
        // numerically meaningful.
        file_id: u128::from_le_bytes(id.FileId.Identifier),
        size: standard.EndOfFile.max(0) as u64,
        modified_ms: filetime_to_unix_ms(basic.LastWriteTime),
    })
}

/// `GetFinalPathNameByHandleW(FILE_NAME_NORMALIZED | VOLUME_NAME_GUID)`, with
/// the two-call length dance the API requires.
fn final_path(handle: HANDLE) -> Result<String, RefusalCode> {
    let mut buffer = vec![0u16; 512];
    loop {
        // SAFETY: `handle` is open for the duration of the call and `buffer` is
        // a valid, writable UTF-16 buffer whose length the wrapper passes.
        let written = unsafe {
            GetFinalPathNameByHandleW(
                handle,
                &mut buffer,
                GETFINALPATHNAMEBYHANDLE_FLAGS(FILE_NAME_NORMALIZED.0 | VOLUME_NAME_GUID.0),
            )
        };
        if written == 0 {
            return Err(refusal(&windows::core::Error::from_thread()));
        }
        let written = written as usize;
        if written >= buffer.len() {
            // On overflow the return value is the required size including the
            // terminator, so this loop runs at most twice.
            buffer.resize(written + 1, 0);
            continue;
        }
        buffer.truncate(written);
        return Ok(String::from_utf16_lossy(&buffer));
    }
}

/// One `GetFileInformationByHandleEx` call for a fixed-size information class.
fn query_by_handle<T: Default>(
    handle: HANDLE,
    class: windows::Win32::Storage::FileSystem::FILE_INFO_BY_HANDLE_CLASS,
) -> Result<T, RefusalCode> {
    let mut info = T::default();
    // SAFETY: `handle` is open; `info` is a valid, writable buffer of exactly
    // the size passed, and every call site pairs `T` with the matching class.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            std::ptr::from_mut(&mut info).cast::<c_void>(),
            std::mem::size_of::<T>() as u32,
        )
    }
    .map_err(|err| refusal(&err))?;
    Ok(info)
}

/// Re-open an object by its canonical name and confirm it is still the same
/// object before anything is written to it.
///
/// The name is the volume-GUID form the kernel produced, so it does not depend
/// on a drive-letter mapping, but a name is still a name: the identity check
/// against `FILE_ID_INFO` is what makes the re-open safe. A mismatch means the
/// object was replaced between the request and now, and is refused rather than
/// acted on.
#[cfg(feature = "elevated-writes")]
fn reopen_verified(target: &Resolved, access: u32) -> Result<OwnedHandle, RefusalCode> {
    let handle = open(&target.canonical, access)?;
    let id: FILE_ID_INFO = query_by_handle(handle.0, FileIdInfo)?;
    if id.VolumeSerialNumber != target.volume_serial
        || u128::from_le_bytes(id.FileId.Identifier) != target.file_id
    {
        return Err(RefusalCode::NotFound);
    }
    Ok(handle)
}

// ---------------------------------------------------------------------------
// Renaming
// ---------------------------------------------------------------------------

/// Build a `FILE_RENAME_INFO` for `FileRenameInfoEx`.
///
/// The struct ends in a variable-length `FileName`, so the buffer is built by
/// hand: `u64`-backed for the 8-byte alignment `SetFileInformationByHandle`
/// expects, sized from `offset_of!` rather than `size_of` so a one-character
/// name does not over-read the tail, and left zeroed everywhere else. Zeroed
/// flags is the whole point — bit 0 is `FILE_RENAME_FLAG_REPLACE_IF_EXISTS`, and
/// an elevated rename that could clobber an existing file is a different and
/// much worse verb than the one the user authorised.
#[cfg(feature = "elevated-writes")]
fn rename_info(root: HANDLE, name: &str) -> Vec<u64> {
    let name: Vec<u16> = name.encode_utf16().collect();
    let name_bytes = name.len() * 2;
    let header = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let total = header + name_bytes;
    let mut buffer = vec![0u64; total.div_ceil(8)];
    let base = buffer.as_mut_ptr().cast::<u8>();
    // SAFETY: `buffer` is at least `total` bytes, 8-byte aligned because it is
    // allocated as `u64`, and every write below lands inside it at the offset
    // the FILE_RENAME_INFO layout puts that field. The buffer is zeroed, so the
    // union (flags) stays 0 and RootDirectory stays null unless written here.
    unsafe {
        base.add(std::mem::offset_of!(FILE_RENAME_INFO, RootDirectory))
            .cast::<HANDLE>()
            .write_unaligned(root);
        base.add(std::mem::offset_of!(FILE_RENAME_INFO, FileNameLength))
            .cast::<u32>()
            .write_unaligned(name_bytes as u32);
        std::ptr::copy_nonoverlapping(name.as_ptr().cast::<u8>(), base.add(header), name_bytes);
    }
    buffer
}

#[cfg(feature = "elevated-writes")]
fn set_rename(handle: HANDLE, info: &[u64]) -> Result<(), RefusalCode> {
    // SAFETY: `handle` is open with DELETE access, which is what a rename
    // requires; `info` is the FILE_RENAME_INFO buffer built above and the length
    // passed is its true byte length.
    unsafe {
        SetFileInformationByHandle(
            handle,
            FileRenameInfoEx,
            info.as_ptr().cast::<c_void>(),
            (info.len() * 8) as u32,
        )
    }
    .map_err(|err| refusal(&err))
}

// ---------------------------------------------------------------------------
// Conversions
// ---------------------------------------------------------------------------

/// Apply the extended-length prefix the helper — never the caller — owns.
///
/// `policy::check_path` refuses a caller-supplied `\\?\`, precisely so that this
/// is the only place it can appear. Canonical forms produced by
/// `GetFinalPathNameByHandleW` already carry it and are passed through.
fn extended(raw: &str) -> String {
    if raw.starts_with(r"\\?\") {
        raw.to_string()
    } else if let Some(rest) = raw.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{rest}")
    } else {
        format!(r"\\?\{raw}")
    }
}

fn wide_z(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Skip `.` and `..`, which are entries of the directory being listed and not
/// children of it, and turn the rest into the wire type.
fn entry_from(data: &WIN32_FIND_DATAW) -> Option<DirEntry> {
    let end = data
        .cFileName
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(data.cFileName.len());
    let name = String::from_utf16_lossy(&data.cFileName[..end]);
    if name == "." || name == ".." {
        return None;
    }
    Some(DirEntry {
        name,
        is_dir: data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0,
        // Reported, never followed. The unelevated enumerator records the same
        // fact the same way, so a privileged scan and an ordinary one describe
        // a junction identically.
        is_reparse: data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0,
        size: (u64::from(data.nFileSizeHigh) << 32) | u64::from(data.nFileSizeLow),
        modified_ms: filetime_to_unix_ms(
            ((i64::from(data.ftLastWriteTime.dwHighDateTime)) << 32)
                | i64::from(data.ftLastWriteTime.dwLowDateTime),
        ),
    })
}

/// 100-nanosecond ticks since 1601 to milliseconds since 1970. A zero or
/// negative tick count means "not recorded", which some filesystems do report.
fn filetime_to_unix_ms(ticks: i64) -> Option<i64> {
    if ticks <= 0 {
        return None;
    }
    Some(ticks / 10_000 - 11_644_473_600_000)
}

/// The Win32 code behind a `windows::core::Error`, when there is one.
fn win32_code(err: &windows::core::Error) -> Option<u32> {
    let hr = err.code().0 as u32;
    // HRESULT_FROM_WIN32 packs the code into the low 16 bits with FACILITY_WIN32.
    (hr & 0xFFFF_0000 == 0x8007_0000).then_some(hr & 0xFFFF)
}

/// Map a Win32 failure onto the wire vocabulary.
///
/// Only three outcomes are distinguished, on purpose. "Denied" and "absent" are
/// the two the app can act on — the first is what an elevation was requested to
/// fix, the second is a file that vanished during a scan — and everything else
/// is one bucket, because a finer taxonomy would be a channel for describing the
/// filesystem outside the pinned root.
fn refusal(err: &windows::core::Error) -> RefusalCode {
    match win32_code(err) {
        Some(code) if code == ERROR_ACCESS_DENIED.0 => RefusalCode::AccessDenied,
        Some(code) if code == ERROR_FILE_NOT_FOUND.0 || code == ERROR_PATH_NOT_FOUND.0 => {
            RefusalCode::NotFound
        }
        _ => RefusalCode::Failed,
    }
}
