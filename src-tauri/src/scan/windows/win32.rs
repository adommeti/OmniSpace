//! The only module in the crate that calls Win32 directly (and the only one
//! allowed to use `unsafe`; see ADR-005). Everything here is a thin, safe
//! wrapper around a handful of documented kernel32 functions from the
//! `windows` crate:
//!
//! * `FindFirstFileExW` (`FindExInfoBasic`, `FIND_FIRST_EX_LARGE_FETCH`) /
//!   `FindNextFileW` / `FindClose` — directory enumeration;
//! * `GetFileAttributesExW` — attributes/timestamps of the scan root;
//! * `CreateFileW` (`FILE_FLAG_BACKUP_SEMANTICS`, zero access) +
//!   `GetFinalPathNameByHandleW` + `CloseHandle` — link-target resolution used
//!   only by the opt-in reparse follow policies;
//! * `CreateFileW` (`FILE_READ_ATTRIBUTES`, `FILE_FLAG_OPEN_REPARSE_POINT`) +
//!   `GetFileInformationByHandleEx` (`FileStandardInfo`, `FileIdInfo`,
//!   `FileAttributeTagInfo`) — per-file allocated size, link count, 128-bit
//!   identity and the root's reparse tag (Standard/Admin profiles only).
//!
//! Every path is passed as an extended-length UTF-16 string, so `MAX_PATH`
//! never applies and the process current directory is never consulted.
//!
//! Signatures were verified against `windows` 0.62.2 sources and the
//! Microsoft Learn pages for each function.
#![allow(unsafe_code)]

use std::ffi::c_void;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
    ERROR_NOT_SUPPORTED, ERROR_NO_MORE_FILES, HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FileAttributeTagInfo, FileIdInfo, FileStandardInfo, FindClose, FindExInfoBasic,
    FindExSearchNameMatch, FindFirstFileExW, FindNextFileW, GetFileAttributesExW,
    GetFileExInfoStandard, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
    FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_STANDARD_INFO, FIND_FIRST_EX_LARGE_FETCH, OPEN_EXISTING, VOLUME_NAME_DOS,
    VOLUME_NAME_GUID, WIN32_FILE_ATTRIBUTE_DATA, WIN32_FIND_DATAW,
};

use super::lister::{DirIter, DirectoryLister, FileIdentity, FileInfo, FileInfoRequest, OsError};
use super::metadata::{
    combine_u64, RawEntry, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
};
use super::path::{wide_until_nul, WinPath};

/// Production lister backed by kernel32.
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32Lister;

/// Decode a `windows::core::Error` into a preserved Win32 code + message.
pub(crate) fn os_error(err: &windows::core::Error) -> OsError {
    let hr = err.code().0 as u32;
    // HRESULT_FROM_WIN32 packs the code into the low 16 bits with FACILITY_WIN32.
    let code = (hr & 0xFFFF_0000 == 0x8007_0000).then_some(hr & 0xFFFF);
    let message = err.message();
    let message = message.trim();
    OsError {
        code,
        message: if message.is_empty() {
            format!("Win32 error 0x{hr:08X}")
        } else {
            message.to_string()
        },
    }
}

fn is_win32(err: &OsError, code: windows::Win32::Foundation::WIN32_ERROR) -> bool {
    err.code == Some(code.0)
}

/// Owned kernel handle closed with `CloseHandle`.
pub(crate) struct OwnedHandle(pub(crate) HANDLE);

impl OwnedHandle {
    /// Open `path` for metadata queries only. `access` is usually
    /// `FILE_READ_ATTRIBUTES` (or `READ_CONTROL` for owner lookups); the
    /// object at `path` itself is opened (`FILE_FLAG_OPEN_REPARSE_POINT`),
    /// directories are allowed (`FILE_FLAG_BACKUP_SEMANTICS`) and every
    /// share mode is granted so a file in use elsewhere still opens.
    pub(crate) fn open_for_query(path: &WinPath, access: u32) -> Result<Self, OsError> {
        let z = path.to_wide_z();
        // SAFETY: `z` is NUL-terminated and outlives the call; all other
        // arguments are plain values/flags documented for CreateFileW.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(z.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }
        .map_err(|e| os_error(&e))?;
        Ok(Self(handle))
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful CreateFileW and is closed
        // exactly once here.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Owned find handle closed with `FindClose`.
struct FindHandle(HANDLE);

// SAFETY: a find handle is a process-wide kernel object; Win32 places no
// thread affinity on FindNextFileW/FindClose. The handle is owned by exactly
// one `Win32DirIter`, which is only ever used from the worker that opened it.
unsafe impl Send for FindHandle {}

impl Drop for FindHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful FindFirstFileExW and is
        // closed exactly once here.
        unsafe {
            let _ = FindClose(self.0);
        }
    }
}

fn entry_from_find_data(data: &WIN32_FIND_DATAW) -> RawEntry {
    let name_wide = wide_until_nul(&data.cFileName).to_vec();
    RawEntry {
        name: String::from_utf16_lossy(&name_wide),
        name_wide,
        attributes: data.dwFileAttributes,
        size: combine_u64(data.nFileSizeHigh, data.nFileSizeLow),
        created_filetime: combine_u64(
            data.ftCreationTime.dwHighDateTime,
            data.ftCreationTime.dwLowDateTime,
        ),
        modified_filetime: combine_u64(
            data.ftLastWriteTime.dwHighDateTime,
            data.ftLastWriteTime.dwLowDateTime,
        ),
        reserved0: data.dwReserved0,
    }
}

/// Reparse tag of the object at `path` (opened without following it).
fn reparse_tag_of(path: &WinPath) -> Result<u32, OsError> {
    let handle = OwnedHandle::open_for_query(path, FILE_READ_ATTRIBUTES.0)?;
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: `handle` is open; `tag` is a valid, writable buffer of exactly
    // the size passed, matching the FileAttributeTagInfo class.
    unsafe {
        GetFileInformationByHandleEx(
            handle.0,
            FileAttributeTagInfo,
            std::ptr::from_mut(&mut tag).cast::<c_void>(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    }
    .map_err(|e| os_error(&e))?;
    Ok(tag.ReparseTag)
}

struct Win32DirIter {
    handle: Option<FindHandle>,
    /// Entry already filled in by `FindFirstFileExW`.
    pending: Option<WIN32_FIND_DATAW>,
}

impl DirIter for Win32DirIter {
    fn next_entry(&mut self) -> Result<Option<RawEntry>, OsError> {
        if let Some(first) = self.pending.take() {
            return Ok(Some(entry_from_find_data(&first)));
        }
        let Some(handle) = self.handle.as_ref() else {
            return Ok(None);
        };
        let mut data = WIN32_FIND_DATAW::default();
        // SAFETY: `handle` is a live find handle owned by this iterator and
        // `data` is a valid, writable WIN32_FIND_DATAW for the call's duration.
        let result = unsafe { FindNextFileW(handle.0, &mut data) };
        match result {
            Ok(()) => Ok(Some(entry_from_find_data(&data))),
            Err(err) => {
                // Either way this listing is finished; release the handle now.
                self.handle = None;
                let err = os_error(&err);
                if is_win32(&err, ERROR_NO_MORE_FILES) {
                    Ok(None)
                } else {
                    Err(err)
                }
            }
        }
    }
}

impl Win32Lister {
    fn attributes(&self, path: &WinPath) -> Result<WIN32_FILE_ATTRIBUTE_DATA, OsError> {
        let z = path.to_wide_z();
        let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
        // SAFETY: `z` is NUL-terminated and outlives the call; `data` is a
        // valid out-buffer of exactly the type GetFileExInfoStandard writes.
        unsafe {
            GetFileAttributesExW(
                PCWSTR(z.as_ptr()),
                GetFileExInfoStandard,
                std::ptr::from_mut(&mut data).cast::<c_void>(),
            )
        }
        .map_err(|e| os_error(&e))?;
        Ok(data)
    }

    fn final_path_with(
        &self,
        handle: HANDLE,
        flags: windows::Win32::Storage::FileSystem::GETFINALPATHNAMEBYHANDLE_FLAGS,
    ) -> Result<WinPath, OsError> {
        let mut buf = vec![0u16; 1_024];
        loop {
            // SAFETY: `handle` is open for the duration; `buf` is a valid,
            // writable UTF-16 buffer whose length is passed by the wrapper.
            let len = unsafe { GetFinalPathNameByHandleW(handle, &mut buf, flags) };
            if len == 0 {
                return Err(os_error(&windows::core::Error::from_thread()));
            }
            let len = len as usize;
            if len >= buf.len() {
                // Return value is the required size including the terminator.
                buf.resize(len + 1, 0);
                continue;
            }
            buf.truncate(len);
            return Ok(WinPath::from_wide(buf));
        }
    }
}

impl DirectoryLister for Win32Lister {
    fn open_dir(&self, dir: &WinPath) -> Result<Box<dyn DirIter + '_>, OsError> {
        let pattern = dir.search_pattern_z();
        let mut data = WIN32_FIND_DATAW::default();
        // SAFETY: `pattern` is NUL-terminated and outlives the call; `data`
        // is a valid WIN32_FIND_DATAW out-buffer (the layout FindExInfoBasic
        // writes); no search filter is passed with FindExSearchNameMatch.
        let result = unsafe {
            FindFirstFileExW(
                PCWSTR(pattern.as_ptr()),
                FindExInfoBasic,
                std::ptr::from_mut(&mut data).cast::<c_void>(),
                FindExSearchNameMatch,
                None,
                FIND_FIRST_EX_LARGE_FETCH,
            )
        };
        match result {
            Ok(handle) => Ok(Box::new(Win32DirIter {
                handle: Some(FindHandle(handle)),
                pending: Some(data),
            })),
            Err(err) => {
                let err = os_error(&err);
                // A directory with no entries at all (empty volume/share root
                // has no `.`/`..`) reports ERROR_FILE_NOT_FOUND for `\*`.
                if is_win32(&err, ERROR_FILE_NOT_FOUND) {
                    if let Ok(attrs) = self.attributes(dir) {
                        if attrs.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
                            return Ok(Box::new(Win32DirIter {
                                handle: None,
                                pending: None,
                            }));
                        }
                    }
                }
                Err(err)
            }
        }
    }

    fn stat(&self, path: &WinPath) -> Result<RawEntry, OsError> {
        let data = self.attributes(path)?;
        // GetFileAttributesEx does not report the reparse tag; ask the
        // handle when the attribute says there is one (best effort).
        let reserved0 = if data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            reparse_tag_of(path).unwrap_or(0)
        } else {
            0
        };
        Ok(RawEntry {
            name_wide: Vec::new(),
            name: String::new(),
            attributes: data.dwFileAttributes,
            size: combine_u64(data.nFileSizeHigh, data.nFileSizeLow),
            created_filetime: combine_u64(
                data.ftCreationTime.dwHighDateTime,
                data.ftCreationTime.dwLowDateTime,
            ),
            modified_filetime: combine_u64(
                data.ftLastWriteTime.dwHighDateTime,
                data.ftLastWriteTime.dwLowDateTime,
            ),
            reserved0,
        })
    }

    fn file_info(&self, path: &WinPath, request: FileInfoRequest) -> Result<FileInfo, OsError> {
        let handle = OwnedHandle::open_for_query(path, FILE_READ_ATTRIBUTES.0)?;
        let mut info = FileInfo::default();

        let mut standard = FILE_STANDARD_INFO::default();
        // SAFETY: `handle` is open; `standard` is a valid, writable buffer of
        // exactly the size passed, matching the FileStandardInfo class.
        unsafe {
            GetFileInformationByHandleEx(
                handle.0,
                FileStandardInfo,
                std::ptr::from_mut(&mut standard).cast::<c_void>(),
                std::mem::size_of::<FILE_STANDARD_INFO>() as u32,
            )
        }
        .map_err(|e| os_error(&e))?;
        if request.allocated_size {
            // AllocationSize is a LARGE_INTEGER; negative would be nonsense
            // and is reported as unavailable rather than wrapped.
            info.allocated_size = u64::try_from(standard.AllocationSize).ok();
        }
        if request.identity {
            info.hard_link_count = Some(standard.NumberOfLinks);
            let mut id = FILE_ID_INFO::default();
            // SAFETY: as above, for the FileIdInfo class/struct pair.
            let result = unsafe {
                GetFileInformationByHandleEx(
                    handle.0,
                    FileIdInfo,
                    std::ptr::from_mut(&mut id).cast::<c_void>(),
                    std::mem::size_of::<FILE_ID_INFO>() as u32,
                )
            };
            match result {
                Ok(()) => {
                    info.identity = Some(FileIdentity {
                        volume_serial: id.VolumeSerialNumber,
                        file_id: id.FileId.Identifier,
                    });
                }
                Err(err) => {
                    let err = os_error(&err);
                    // Filesystems/redirectors that do not implement
                    // FileIdInformation (older SMB servers, some third-party
                    // filesystems) answer with one of these; identity is then
                    // simply unavailable — the record shows it as such.
                    let unsupported = is_win32(&err, ERROR_INVALID_PARAMETER)
                        || is_win32(&err, ERROR_NOT_SUPPORTED)
                        || is_win32(&err, ERROR_INVALID_FUNCTION);
                    if !unsupported {
                        return Err(err);
                    }
                }
            }
        }
        Ok(info)
    }

    fn final_path(&self, dir: &WinPath) -> Result<WinPath, OsError> {
        let z = dir.to_wide_z();
        // SAFETY: `z` is NUL-terminated and outlives the call. Zero desired
        // access + BACKUP_SEMANTICS opens a directory for querying only; the
        // reparse point is *followed* (no OPEN_REPARSE_POINT) so the final
        // path is the link target.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(z.as_ptr()),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                None,
            )
        }
        .map_err(|e| os_error(&e))?;
        let owned = OwnedHandle(handle);
        match self.final_path_with(owned.0, VOLUME_NAME_DOS) {
            Ok(path) => Ok(path),
            // Volumes without a drive letter have no DOS name; the GUID form
            // is still unique and extended-length.
            Err(_) => self.final_path_with(owned.0, VOLUME_NAME_GUID),
        }
    }
}
