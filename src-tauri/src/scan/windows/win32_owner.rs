//! Owner SID and SID→account lookups over advapi32 (ADR-006). Together with
//! `win32.rs` this is the only `unsafe` code in the crate.
//!
//! * `CreateFileW` (`READ_CONTROL`, `FILE_FLAG_OPEN_REPARSE_POINT`) +
//!   `GetSecurityInfo(SE_FILE_OBJECT, OWNER_SECURITY_INFORMATION)` +
//!   `ConvertSidToStringSidW` + `LocalFree` — owner of the object *at* the
//!   path (a link's own owner, not its target's), via a handle so extended-
//!   length paths are honoured exactly like enumeration;
//! * `ConvertStringSidToSidW` + `LookupAccountSidW` — `DOMAIN\name` for a
//!   SID string, cached process-wide (PRD FR-403).
//!
//! Signatures verified against `windows` 0.62.2 sources and Microsoft Learn.
#![allow(unsafe_code)]

use std::sync::{Mutex, PoisonError};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    LocalFree, ERROR_INSUFFICIENT_BUFFER, ERROR_NONE_MAPPED, HLOCAL, WIN32_ERROR,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSidToSidW, GetSecurityInfo, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    LookupAccountSidW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SID_NAME_USE,
};
use windows::Win32::Storage::FileSystem::READ_CONTROL;

use crate::enrichment::{OwnerEnricher, OwnerLookupError, SidNameCache, SidResolver};

use super::path::WinPath;
use super::win32::{os_error, OwnedHandle};

/// Memory returned by the security APIs that must go back through `LocalFree`.
struct LocalGuard(HLOCAL);

impl Drop for LocalGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            // SAFETY: the pointer was allocated by the system for us
            // (GetSecurityInfo / ConvertSidToStringSidW / ConvertStringSidToSidW)
            // and is freed exactly once here.
            unsafe {
                let _ = LocalFree(Some(self.0));
            }
        }
    }
}

fn lookup_error(err: &windows::core::Error) -> OwnerLookupError {
    let os = os_error(err);
    OwnerLookupError::new(os.os_code_i32(), os.message)
}

fn win32_lookup_error(status: WIN32_ERROR) -> OwnerLookupError {
    lookup_error(&windows::core::Error::from(status))
}

/// SID string of `sid` (`S-1-5-…`).
fn sid_to_string(sid: PSID) -> Result<String, OwnerLookupError> {
    let mut text = PWSTR::null();
    // SAFETY: `sid` is a valid SID pointer for the call's duration; `text`
    // receives a LocalAlloc'd string that the guard frees.
    unsafe { ConvertSidToStringSidW(sid, &mut text) }.map_err(|e| lookup_error(&e))?;
    let _guard = LocalGuard(HLOCAL(text.as_ptr().cast()));
    // SAFETY: `text` is a valid NUL-terminated wide string until the guard drops.
    let s = unsafe { text.to_string() }
        .map_err(|_| OwnerLookupError::new(None, "SID string is not valid UTF-16"))?;
    Ok(s)
}

/// Production owner lookup: opens each object for `READ_CONTROL` only.
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32OwnerEnricher;

impl OwnerEnricher for Win32OwnerEnricher {
    fn owner_sid(&self, display_path: &str) -> Result<Option<String>, OwnerLookupError> {
        let path = WinPath::from_internal(display_path);
        let handle = OwnedHandle::open_for_query(&path, READ_CONTROL.0)
            .map_err(|os| OwnerLookupError::new(os.os_code_i32(), os.message))?;
        let mut owner = PSID(std::ptr::null_mut());
        let mut descriptor = PSECURITY_DESCRIPTOR(std::ptr::null_mut());
        // SAFETY: `handle` is open with READ_CONTROL; the out-pointers are
        // valid for the call. `owner` points *into* `descriptor`, which the
        // guard frees after the SID has been converted.
        let status = unsafe {
            GetSecurityInfo(
                handle.0,
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                Some(&mut owner),
                None,
                None,
                None,
                Some(&mut descriptor),
            )
        };
        if status.is_err() {
            return Err(win32_lookup_error(status));
        }
        let _guard = LocalGuard(HLOCAL(descriptor.0));
        if owner.is_invalid() {
            // A descriptor without an owner (possible on some non-NTFS
            // volumes): truthfully "no owner" rather than an error.
            return Ok(None);
        }
        sid_to_string(owner).map(Some)
    }
}

/// `LookupAccountSidW`-backed resolver with a process-wide cache of both
/// resolved and definitively unresolved (`ERROR_NONE_MAPPED`) SIDs.
/// Transient failures (unreachable domain controller) are not cached so a
/// later scan can retry.
///
/// The cache is keyed per principal, never per file, and is capped by
/// [`SidNameCache`] (issue #49). The lock is released before the
/// `LookupAccountSidW` call so a slow domain controller cannot serialise
/// the enrichment workers.
#[derive(Debug, Default)]
pub struct Win32SidResolver {
    cache: Mutex<SidNameCache>,
}

impl Win32SidResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Entries dropped because more distinct principals were met than the
    /// cache holds. See [`SidNameCache::evictions`].
    pub fn cache_evictions(&self) -> u64 {
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .evictions()
    }

    fn lookup(sid_text: &str) -> Result<Option<String>, OwnerLookupError> {
        let mut wide: Vec<u16> = sid_text.encode_utf16().collect();
        wide.push(0);
        let mut sid = PSID(std::ptr::null_mut());
        // SAFETY: `wide` is NUL-terminated and outlives the call; `sid`
        // receives a LocalAlloc'd SID freed by the guard.
        unsafe { ConvertStringSidToSidW(PCWSTR(wide.as_ptr()), &mut sid) }
            .map_err(|e| lookup_error(&e))?;
        let _guard = LocalGuard(HLOCAL(sid.0));

        let mut name_len = 0u32;
        let mut domain_len = 0u32;
        let mut kind = SID_NAME_USE::default();
        // SAFETY: first call sizes the buffers (both lengths zero, no
        // buffers passed); it is documented to fail with
        // ERROR_INSUFFICIENT_BUFFER and fill in the required lengths.
        let probe = unsafe {
            LookupAccountSidW(
                PCWSTR::null(),
                sid,
                None,
                &mut name_len,
                None,
                &mut domain_len,
                &mut kind,
            )
        };
        if let Err(err) = probe {
            match WIN32_ERROR::from_error(&err) {
                Some(ERROR_INSUFFICIENT_BUFFER) => {}
                Some(ERROR_NONE_MAPPED) => return Ok(None),
                _ => return Err(lookup_error(&err)),
            }
        }
        if name_len == 0 {
            return Ok(None);
        }
        let mut name = vec![0u16; name_len as usize];
        let mut domain = vec![0u16; domain_len.max(1) as usize];
        // SAFETY: buffers are exactly the sizes the probe requested and stay
        // alive for the call; lengths are passed by pointer as documented.
        let result = unsafe {
            LookupAccountSidW(
                PCWSTR::null(),
                sid,
                Some(PWSTR(name.as_mut_ptr())),
                &mut name_len,
                Some(PWSTR(domain.as_mut_ptr())),
                &mut domain_len,
                &mut kind,
            )
        };
        if let Err(err) = result {
            return match WIN32_ERROR::from_error(&err) {
                Some(ERROR_NONE_MAPPED) => Ok(None),
                _ => Err(lookup_error(&err)),
            };
        }
        let name = String::from_utf16_lossy(&name[..(name_len as usize).min(name.len())]);
        let domain = String::from_utf16_lossy(&domain[..(domain_len as usize).min(domain.len())]);
        Ok(Some(if domain.is_empty() {
            name
        } else {
            format!("{domain}\\{name}")
        }))
    }
}

impl SidResolver for Win32SidResolver {
    fn resolve(&self, sid: &str) -> Result<Option<String>, OwnerLookupError> {
        if let Some(hit) = self
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(sid)
            .cloned()
        {
            return Ok(hit);
        }
        let resolved = Self::lookup(sid)?;
        self.cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(sid.to_string(), resolved.clone());
        Ok(resolved)
    }
}
