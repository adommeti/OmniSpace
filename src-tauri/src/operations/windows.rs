//! Windows Shell file operations via `IFileOperation` (ARCHITECTURE.md §16).
//!
//! Explorer's own engine handles the cases a naive `rename`/`copy` gets wrong:
//! long paths, cross-volume moves, per-item ACL and stream semantics, and the
//! Recycle Bin — which has no public API other than this one.
//!
//! Two deliberate limits:
//!
//! * **Permanent delete does not go through the Shell.** It uses `std::fs`, so
//!   it cannot be silently turned into something else by a Shell policy, a
//!   handler, or a flag combination.
//! * **Recycle refuses before it acts.** `FOF_ALLOWUNDO` on a volume with no
//!   Recycle Bin can delete outright, which invariant 11 forbids. Recycle is
//!   offered only for local fixed/removable volumes and additionally asks the
//!   Shell for recycle semantics, so the operation fails rather than deleting
//!   (SECURITY_AND_PRIVACY.md §6).
//!
//! This is the only file in the operations module allowed to use `unsafe`, and
//! every block below is a COM call whose safety argument is the same: the
//! interface pointer is live, the wide strings are NUL-terminated and outlive
//! the call, and no buffer is written by the callee.
#![allow(unsafe_code)]

use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName, FILEOPERATION_FLAGS,
    FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR,
    FOF_NOERRORUI, FOF_SILENT,
};

use crate::domain::{CancellationToken, ItemIssue};
use crate::locations::VolumeKind;

use super::fsops::{FileMutator, StdMutator};
use super::recycle::{self, RecycleBin};
use super::validate::Rejection;

/// Quiet, non-interactive, fail-early. OmniSpace has already previewed and
/// confirmed; the Shell must not put its own dialog in front of the user.
const BASE_FLAGS: FILEOPERATION_FLAGS = FILEOPERATION_FLAGS(
    FOF_NOCONFIRMATION.0
        | FOF_NOERRORUI.0
        | FOF_SILENT.0
        | FOF_NOCONFIRMMKDIR.0
        | FOFX_EARLYFAILURE.0,
);

/// Shell-backed mutator. Used for copy, move, rename and recycle on Windows.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShellMutator;

/// Balances `CoInitializeEx` on the thread that created it.
struct ComApartment;

impl ComApartment {
    fn enter() -> Result<Self, Rejection> {
        // SAFETY: no reserved pointer, and the matching CoUninitialize runs in
        // `Drop` on this same thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        // S_FALSE means the apartment already existed; it still needs a
        // matching uninitialise, so both success codes are accepted.
        if hr.is_err() {
            return Err(Rejection {
                issue: ItemIssue::FailedIo,
                os_code: Some(hr.0),
                message: "Could not initialise the Windows Shell".into(),
            });
        }
        Ok(Self)
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        // SAFETY: paired with the CoInitializeEx in `enter`, same thread.
        unsafe { CoUninitialize() };
    }
}

fn wide_z(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn shell_item(path: &Path) -> Result<IShellItem, Rejection> {
    let wide = wide_z(&path.to_string_lossy());
    // SAFETY: `wide` is NUL-terminated and outlives the call; the callee only
    // reads it and returns a new reference we own.
    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }.map_err(|e| com_error(&e))
}

fn operation(flags: FILEOPERATION_FLAGS) -> Result<IFileOperation, Rejection> {
    // SAFETY: standard COM activation of a documented class; the interface is
    // inferred from the requested type.
    let op: IFileOperation =
        unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }.map_err(|e| com_error(&e))?;
    // SAFETY: `op` is a live interface pointer.
    unsafe { op.SetOperationFlags(flags) }.map_err(|e| com_error(&e))?;
    Ok(op)
}

/// Run the queued operation and report an abort as an abort, not a success.
fn perform(op: &IFileOperation) -> Result<(), Rejection> {
    // SAFETY: `op` is live and has at least one queued operation.
    unsafe { op.PerformOperations() }.map_err(|e| com_error(&e))?;
    // SAFETY: as above.
    let aborted = unsafe { op.GetAnyOperationsAborted() }.map_err(|e| com_error(&e))?;
    if aborted.as_bool() {
        return Err(Rejection {
            issue: ItemIssue::FailedIo,
            os_code: None,
            message: "Windows aborted the operation".into(),
        });
    }
    Ok(())
}

/// `HRESULT` carrying a Win32 code (`0x8007xxxx`) keeps that code, so the UI
/// can say "access denied" rather than a hexadecimal number.
fn com_error(err: &windows::core::Error) -> Rejection {
    let hr = err.code().0;
    // FACILITY_WIN32 (7) in bits 16..27 means the low word is a Win32 code.
    let win32 = (((hr as u32) >> 16) & 0x7FF) == 7;
    let os_code = if win32 {
        Some((hr as u32 & 0xFFFF) as i32)
    } else {
        Some(hr)
    };
    let issue = match os_code {
        Some(5) if win32 => ItemIssue::Inaccessible,
        Some(2) | Some(3) if win32 => ItemIssue::Missing,
        _ => ItemIssue::FailedIo,
    };
    Rejection {
        issue,
        os_code,
        message: err.message(),
    }
}

/// Split a destination into the parent folder the Shell needs and the new name.
fn split_destination(dst: &Path) -> Result<(&Path, Vec<u16>), Rejection> {
    let parent = dst.parent().ok_or_else(|| Rejection {
        issue: ItemIssue::Unsupported,
        os_code: None,
        message: "The destination has no parent folder".into(),
    })?;
    let name = dst.file_name().ok_or_else(|| Rejection {
        issue: ItemIssue::Unsupported,
        os_code: None,
        message: "The destination has no name".into(),
    })?;
    Ok((parent, wide_z(&name.to_string_lossy())))
}

/// The one Win32 call in this module's Recycle Bin answer; `recycle_bin_for`
/// (all platforms) does everything else. `pub(super)` because it is also the
/// seam `recycle::platform_drive_kind` calls into on Windows.
pub(super) fn drive_kind(letter: char) -> VolumeKind {
    let root = wide_z(&format!("{letter}:\\"));
    // SAFETY: `root` is a NUL-terminated wide string that outlives the call.
    let raw = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
    crate::locations::volumes::kind_for_drive_type(raw)
}

/// Local volumes are the only ones with a Recycle Bin OmniSpace will trust.
/// A network or virtual path is refused up front rather than risking an
/// `FOF_ALLOWUNDO` delete that quietly becomes permanent. Shares the exact
/// predicate `service::assign_destinations` uses at preview (issue #86), so
/// this refusal is never a surprise the user only meets after confirming.
fn has_recycle_bin(path: &Path) -> bool {
    recycle::recycle_bin_for(&path.to_string_lossy(), drive_kind) == RecycleBin::Present
}

impl FileMutator for ShellMutator {
    fn copy(&self, src: &Path, dst: &Path, _cancel: &CancellationToken) -> Result<u64, Rejection> {
        super::fsops::ensure_parent(dst)?;
        let _com = ComApartment::enter()?;
        let (parent, name) = split_destination(dst)?;
        let op = operation(BASE_FLAGS)?;
        let item = shell_item(src)?;
        let folder = shell_item(parent)?;
        // SAFETY: all three interface pointers are live; `name` outlives the call.
        unsafe { op.CopyItem(&item, &folder, PCWSTR(name.as_ptr()), None) }
            .map_err(|e| com_error(&e))?;
        perform(&op)?;
        // The Shell reports no byte count; the caller charges the source size.
        Ok(0)
    }

    fn move_to(
        &self,
        src: &Path,
        dst: &Path,
        _cancel: &CancellationToken,
    ) -> Result<u64, Rejection> {
        super::fsops::ensure_parent(dst)?;
        let _com = ComApartment::enter()?;
        let (parent, name) = split_destination(dst)?;
        let op = operation(BASE_FLAGS)?;
        let item = shell_item(src)?;
        let folder = shell_item(parent)?;
        // SAFETY: as in `copy`.
        unsafe { op.MoveItem(&item, &folder, PCWSTR(name.as_ptr()), None) }
            .map_err(|e| com_error(&e))?;
        perform(&op)?;
        Ok(0)
    }

    fn rename(&self, src: &Path, dst: &Path) -> Result<(), Rejection> {
        let _com = ComApartment::enter()?;
        let (_, name) = split_destination(dst)?;
        let op = operation(BASE_FLAGS)?;
        let item = shell_item(src)?;
        // SAFETY: `item` is live and `name` outlives the call.
        unsafe { op.RenameItem(&item, PCWSTR(name.as_ptr()), None) }.map_err(|e| com_error(&e))?;
        perform(&op)
    }

    fn recycle(&self, src: &Path) -> Result<(), Rejection> {
        if !has_recycle_bin(src) {
            return Err(Rejection {
                issue: ItemIssue::Unsupported,
                os_code: None,
                message: "This location has no Recycle Bin. Quarantine or permanent delete are \
                          separate choices."
                    .into(),
            });
        }
        let _com = ComApartment::enter()?;
        let flags = FILEOPERATION_FLAGS(BASE_FLAGS.0 | FOF_ALLOWUNDO.0 | FOFX_RECYCLEONDELETE.0);
        let op = operation(flags)?;
        let item = shell_item(src)?;
        // SAFETY: `op` and `item` are live interface pointers.
        unsafe { op.DeleteItem(&item, None) }.map_err(|e| com_error(&e))?;
        perform(&op)
    }

    fn delete(&self, src: &Path, cancel: &CancellationToken) -> Result<(), Rejection> {
        // Deliberately not the Shell: a permanent delete must be exactly that.
        StdMutator.delete(src, cancel)
    }

    fn supports_recycle(&self) -> bool {
        true
    }

    fn name(&self) -> &'static str {
        "shell"
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn network_and_virtual_paths_have_no_recycle_bin() {
        assert!(!has_recycle_bin(Path::new("\\\\fs01\\eng\\a.txt")));
        assert!(!has_recycle_bin(Path::new("\\\\?\\UNC\\fs01\\eng\\a.txt")));
        assert!(!has_recycle_bin(Path::new("relative\\a.txt")));
    }

    #[test]
    fn the_temp_volume_has_one() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(has_recycle_bin(tmp.path()));
    }

    #[test]
    fn a_destination_is_split_into_folder_and_name() {
        let (parent, name) = split_destination(Path::new("C:\\out\\a.txt")).unwrap();
        assert_eq!(parent, Path::new("C:\\out"));
        assert_eq!(String::from_utf16_lossy(&name[..name.len() - 1]), "a.txt");
    }
}
