//! Win32 logical-drive enumeration backing `super::list_volumes`/
//! `super::volume_for_letter`. The only `unsafe` in the `locations` module
//! (ADR-005) — a handful of documented kernel32/mpr functions from the
//! `windows` crate, each wrapped so a single drive's failure never aborts
//! the whole enumeration:
//!
//! * `GetLogicalDrives` — bitmask of present drive letters;
//! * `GetDriveTypeW` — fixed/removable/remote/optical/unknown classification;
//! * `GetVolumeInformationW` — label + filesystem name. Failure here (no
//!   media, a disconnected share) is the definition of "not ready" and is
//!   swallowed, not propagated;
//! * `GetDiskFreeSpaceExW` — capacity/free bytes. Failure degrades to
//!   `None`/`None`, not an error;
//! * `WNetGetConnectionW` — UNC target of a `DRIVE_REMOTE` drive. Failure
//!   degrades to `None`.
//!
//! An empty optical/removable drive can otherwise trigger the classic Win32
//! "please insert a disk" hard-error popup from `GetVolumeInformationW`/
//! `GetDiskFreeSpaceExW`. `ErrorModeGuard` suppresses that for the calling
//! thread via `SetThreadErrorMode(SEM_FAILCRITICALERRORS, ..)` for the
//! duration of each probe and restores the previous mode on drop.
//!
//! None of these calls can be cancelled or given a timeout, and on a mapped
//! drive whose server is unreachable they block for the SMB timeout. Each
//! probe therefore runs on its own worker thread under
//! `super::probe_within_deadline`, which reports a drive that has not
//! answered by `super::PROBE_TIMEOUT` as unavailable instead of waiting.
//!
//! Signatures were verified against `windows` 0.62.2 sources
//! (`~/.cargo/registry/src/*/windows-0.62.2/src/Windows/Win32/...`).

#![allow(unsafe_code)]

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_MORE_DATA, NO_ERROR};
use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows::Win32::System::Diagnostics::Debug::{
    SetThreadErrorMode, SEM_FAILCRITICALERRORS, THREAD_ERROR_MODE,
};
use windows::Win32::System::WindowsProgramming::DRIVE_REMOTE;

use crate::error::AppResult;

use super::{
    kind_for_drive_type, probe_within_deadline, root_path_for_letter, VolumeInfo, PROBE_TIMEOUT,
};

/// A UTF-16, NUL-terminated encoding of `s`. Valid for the duration of the
/// call that borrows its pointer, same convention as
/// `scan::windows::path::WinPath::to_wide_z`.
fn to_wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Decode a fixed UTF-16 buffer written by a Win32 call, stopping at the
/// first NUL (or the whole buffer if the call filled it exactly).
fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// RAII guard around `SetThreadErrorMode(SEM_FAILCRITICALERRORS, ..)`,
/// restoring the thread's previous error mode on drop. `SetThreadErrorMode`
/// has no documented failure mode for a valid flag value; if it somehow
/// fails anyway, enumeration proceeds without suppression rather than
/// aborting — a stray OS dialog is preferable to no drive list at all.
struct ErrorModeGuard {
    previous: THREAD_ERROR_MODE,
}

impl ErrorModeGuard {
    fn engage() -> Option<Self> {
        let mut previous = THREAD_ERROR_MODE::default();
        // SAFETY: `previous` is a valid, writable out-pointer for the
        // duration of this call.
        let result = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut previous)) };
        result.ok().map(|()| Self { previous })
    }
}

impl Drop for ErrorModeGuard {
    fn drop(&mut self) {
        // SAFETY: restoring a previously-observed thread error mode; no
        // out-pointer is requested so `None` is valid.
        unsafe {
            let _ = SetThreadErrorMode(self.previous, None);
        }
    }
}

/// UNC target of a mapped drive letter, e.g. `\\server\share`. `None` when
/// the drive is not actually connected (a stale/disconnected mapping) or the
/// lookup otherwise fails.
fn remote_path_for_letter(letter: char) -> Option<String> {
    let local = to_wide_z(&format!("{letter}:"));
    let local = PCWSTR(local.as_ptr());

    let mut buf = vec![0u16; 261];
    let mut len = buf.len() as u32;
    // SAFETY: `local` is NUL-terminated and outlives both calls below; `buf`
    // is a valid, writable UTF-16 buffer whose declared length is `len`.
    let mut result = unsafe { WNetGetConnectionW(local, Some(PWSTR(buf.as_mut_ptr())), &mut len) };
    if result == ERROR_MORE_DATA {
        // `len` now holds the required size (in wchars, including the NUL)
        // as reported by the failed call above.
        buf.resize(len as usize, 0);
        // SAFETY: as above, with `buf` grown to the exact size just reported.
        result = unsafe { WNetGetConnectionW(local, Some(PWSTR(buf.as_mut_ptr())), &mut len) };
    }
    (result == NO_ERROR).then(|| wide_to_string(&buf))
}

/// Probe a single present drive letter. Never fails: per-API failures
/// degrade individual fields rather than the whole entry (see module docs).
/// Engages its own `ErrorModeGuard`: the error mode is per-thread, and this
/// runs on a worker thread under `probe_within_deadline`.
fn probe_volume(letter: char) -> VolumeInfo {
    let _guard = ErrorModeGuard::engage();
    let (root_path, drive_letter) = root_path_for_letter(letter);
    let root_wide = to_wide_z(&root_path);
    let root = PCWSTR(root_wide.as_ptr());

    // SAFETY: `root` is NUL-terminated and outlives this call. `GetDriveTypeW`
    // has no failure mode to report beyond DRIVE_UNKNOWN/DRIVE_NO_ROOT_DIR.
    let raw_kind = unsafe { GetDriveTypeW(root) };
    let kind = kind_for_drive_type(raw_kind);

    let mut label_buf = vec![0u16; 261];
    let mut filesystem_buf = vec![0u16; 261];
    // SAFETY: `root` is NUL-terminated and outlives this call; `label_buf`
    // and `filesystem_buf` are valid, writable UTF-16 buffers of the length
    // passed as slices. No serial number/component length/flags are
    // requested.
    let info_ready = unsafe {
        GetVolumeInformationW(
            root,
            Some(&mut label_buf),
            None,
            None,
            None,
            Some(&mut filesystem_buf),
        )
    }
    .is_ok();

    let (label, filesystem) = if info_ready {
        let filesystem = wide_to_string(&filesystem_buf);
        (
            wide_to_string(&label_buf),
            (!filesystem.is_empty()).then_some(filesystem),
        )
    } else {
        (String::new(), None)
    };

    let mut free_bytes_available: u64 = 0;
    let mut total_bytes: u64 = 0;
    // SAFETY: `root` is NUL-terminated and outlives this call; both
    // out-pointers reference valid, writable `u64` locals for the call's
    // duration. The caller-quota-aware total is not requested.
    let space_ok = unsafe {
        GetDiskFreeSpaceExW(
            root,
            Some(&mut free_bytes_available),
            Some(&mut total_bytes),
            None,
        )
    }
    .is_ok();
    let (capacity_bytes, free_bytes) = if space_ok {
        (Some(total_bytes), Some(free_bytes_available))
    } else {
        (None, None)
    };

    let remote_path = (raw_kind == DRIVE_REMOTE)
        .then(|| remote_path_for_letter(letter))
        .flatten();

    VolumeInfo {
        root_path,
        drive_letter,
        kind,
        label,
        filesystem,
        capacity_bytes,
        free_bytes,
        remote_path,
        ready: info_ready,
    }
}

/// See `super::list_volumes`. `GetLogicalDrives` returns a plain bitmask (no
/// `Result` in the binding) and has no reachable failure mode from a normal
/// process, so this never actually returns `Err` today; `AppResult` is kept
/// for signature stability with the rest of `locations::` and so a future
/// fallible step does not become a breaking API change.
pub(super) fn list_volumes() -> AppResult<Vec<VolumeInfo>> {
    // SAFETY: takes no arguments; returns a bitmask of present drive letters.
    let mask = unsafe { GetLogicalDrives() };
    let letters: Vec<char> = (0..26u32)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| char::from(b'A' + bit as u8))
        .collect();
    Ok(probe_within_deadline(&letters, PROBE_TIMEOUT, probe_volume))
}

/// See `super::volume_for_letter`.
pub(super) fn volume_for_letter(letter: char) -> AppResult<Option<VolumeInfo>> {
    if !letter.is_ascii_alphabetic() {
        return Ok(None);
    }
    let bit = u32::from(letter.to_ascii_uppercase() as u8 - b'A');
    // SAFETY: takes no arguments; returns a bitmask of present drive letters.
    let mask = unsafe { GetLogicalDrives() };
    if mask & (1 << bit) == 0 {
        return Ok(None);
    }
    Ok(probe_within_deadline(&[letter], PROBE_TIMEOUT, probe_volume).pop())
}
