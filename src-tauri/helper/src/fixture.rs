//! What kind of account this process runs as (ADR-015 "Windows validation
//! required").
//!
//! The peer check in [`crate::pipe`] only means what ADR-015 says it means —
//! consent, scope and same-user squatting resistance — when the caller is a
//! split-token administrator running with UAC enabled at medium integrity. The
//! medium mandatory label on the pipe's security descriptor is invisible on a
//! machine where UAC is off, or where the caller's token has no linked full
//! half at all: a plain administrator (built-in `Administrator`, or any admin
//! account with UAC disabled) passes every existing test while never being
//! filtered. This module answers, cheaply and without guessing, "is the
//! process asking that question actually in the shape the question assumes?"
//!
//! Kept split the way `elevation::launch` is split (ADR-015 decision 11): a
//! pure classification function that is tested on every development platform,
//! and a Windows-only probe that reads the two facts the classification needs
//! (this process's token elevation type, and the machine-wide `EnableLUA`
//! policy). Nothing here calls into the pipe protocol or changes any check it
//! performs — this is read-only diagnostics for the test fixture in
//! `helper/tests/uac_fixture.rs`.

use std::fmt;

/// Raw `TOKEN_ELEVATION_TYPE` values (`windows::Win32::Security`). Kept as
/// plain constants, rather than importing the `windows` crate, so this module
/// stays compilable — and tested — on every platform.
const ELEVATION_TYPE_DEFAULT: i32 = 1;
const ELEVATION_TYPE_FULL: i32 = 2;
const ELEVATION_TYPE_LIMITED: i32 = 3;

/// The well-known service-account SIDs: LOCAL SYSTEM, LOCAL SERVICE and
/// NETWORK SERVICE. A CI runner started as a Windows service typically runs as
/// one of these, and none of them is a meaningful answer to "is this a
/// split-token administrator".
const SERVICE_SIDS: [&str; 3] = ["S-1-5-18", "S-1-5-19", "S-1-5-20"];

/// What kind of account owns this process's token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminKind {
    /// An administrator account whose token has a linked counterpart — the
    /// shape UAC filtering assumes. This is the only kind the split-token
    /// tests are valid against.
    SplitTokenAdmin,
    /// An administrator token with no linked half at all: UAC disabled, the
    /// built-in `Administrator` account, or an admin account reached through a
    /// service logon. Every existing peer-check test still passes here, which
    /// is exactly the false-green ADR-015 warns about.
    PlainAdmin,
    /// A non-administrator token.
    Standard,
    /// One of the well-known service accounts (SYSTEM, LOCAL SERVICE,
    /// NETWORK SERVICE).
    Service,
}

impl fmt::Display for AdminKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AdminKind::SplitTokenAdmin => "split-token administrator",
            AdminKind::PlainAdmin => "plain administrator (no linked token)",
            AdminKind::Standard => "standard user",
            AdminKind::Service => "service account (SYSTEM, LOCAL SERVICE or NETWORK SERVICE)",
        })
    }
}

/// The three facts that decide whether the split-token/UAC tests are being
/// exercised under the shape they assume.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerFixture {
    pub admin: AdminKind,
    pub uac_enabled: bool,
    /// Whether *this process's* token is elevated. Kept separate from `admin`
    /// because a split-token administrator can hold either half: a normal
    /// unelevated shell holds the filtered token, but an elevated shell (or a
    /// test launched from one) holds the full one, and only the former is the
    /// medium-integrity fixture the peer check needs exercised.
    pub elevated: bool,
}

impl RunnerFixture {
    /// The one shape the ADR-015 split-token/UAC tests are valid under: a
    /// split-token administrator, UAC on, running unelevated at medium
    /// integrity.
    pub fn is_medium_integrity_split_token(&self) -> bool {
        self.admin == AdminKind::SplitTokenAdmin && self.uac_enabled && !self.elevated
    }
}

impl fmt::Display for RunnerFixture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}, UAC {}, token {}",
            self.admin,
            if self.uac_enabled {
                "enabled"
            } else {
                "disabled"
            },
            if self.elevated {
                "elevated"
            } else {
                "at medium integrity"
            },
        )
    }
}

/// Pure classification over the three facts the Windows half reads:
/// `user_sid` (this process's `TOKEN_USER` SID as a string), `elevation_type`
/// (the raw `TOKEN_ELEVATION_TYPE` value) and `token_is_elevated`
/// (`TOKEN_ELEVATION.TokenIsElevated != 0`).
pub fn classify(user_sid: &str, elevation_type: i32, token_is_elevated: bool) -> (AdminKind, bool) {
    if SERVICE_SIDS.contains(&user_sid) {
        return (AdminKind::Service, token_is_elevated);
    }
    match elevation_type {
        ELEVATION_TYPE_LIMITED => (AdminKind::SplitTokenAdmin, false),
        ELEVATION_TYPE_FULL => (AdminKind::SplitTokenAdmin, true),
        ELEVATION_TYPE_DEFAULT if token_is_elevated => (AdminKind::PlainAdmin, true),
        _ => (AdminKind::Standard, false),
    }
}

#[cfg(windows)]
pub use win32::runner_admin_fixture;

/// The Windows probe: reads this process's token elevation type and the
/// machine-wide `EnableLUA` policy, then hands both to [`classify`].
///
/// Per ADR-011 this module compiles only in the Windows CI job.
#[cfg(windows)]
pub mod win32 {
    #![allow(unsafe_code)]
    // `unsafe_code` is denied crate-wide; opted into here for the same reason
    // as `pipe.rs` — a token and the registry cannot be reached from safe
    // Rust. Every `unsafe` block wraps a single documented Win32 call.

    use std::ffi::c_void;

    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TokenElevationType, TOKEN_ELEVATION,
        TOKEN_ELEVATION_TYPE, TOKEN_QUERY,
    };
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    use crate::pipe::{own_user_sid, OwnedHandle};

    use super::{classify, RunnerFixture};

    const ELEVATION_TYPE_BYTES: u32 = std::mem::size_of::<TOKEN_ELEVATION_TYPE>() as u32;
    const ELEVATION_BYTES: u32 = std::mem::size_of::<TOKEN_ELEVATION>() as u32;

    fn wide_z(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Reads this process's token elevation type/state and the machine's
    /// `EnableLUA` policy, and classifies the result.
    ///
    /// Returns `Err` rather than guessing when a read fails — the test this
    /// feeds must fail loudly, never silently pass a fixture it never
    /// actually checked.
    pub fn runner_admin_fixture() -> Result<RunnerFixture, windows::core::Error> {
        let sid = own_user_sid()?;

        let mut token = HANDLE(std::ptr::null_mut());
        // SAFETY: `GetCurrentProcess` returns a pseudo-handle needing no
        // release; `token` is a valid out-parameter.
        unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY,
                std::ptr::from_mut(&mut token),
            )
        }?;
        let token = OwnedHandle(token);

        let mut kind = TOKEN_ELEVATION_TYPE::default();
        let mut returned = 0u32;
        // SAFETY: `kind` is a valid, fixed-size out-buffer of the exact size
        // passed, and `returned` is a valid out-parameter.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenElevationType,
                Some(std::ptr::from_mut(&mut kind).cast::<c_void>()),
                ELEVATION_TYPE_BYTES,
                &mut returned,
            )
        }?;

        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned = 0u32;
        // SAFETY: same shape as above, for the fixed-size `TOKEN_ELEVATION`.
        unsafe {
            GetTokenInformation(
                token.0,
                TokenElevation,
                Some(std::ptr::from_mut(&mut elevation).cast::<c_void>()),
                ELEVATION_BYTES,
                &mut returned,
            )
        }?;

        let subkey = wide_z(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System");
        let name = wide_z("EnableLUA");
        let mut value = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: `subkey` and `name` are NUL-terminated and outlive the
        // call; `value`/`size` are valid, correctly-sized out-parameters.
        unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(name.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some(std::ptr::from_mut(&mut value).cast::<c_void>()),
                Some(&mut size),
            )
        }
        .ok()?;

        let (admin, elevated) = classify(&sid, kind.0, elevation.TokenIsElevated != 0);
        Ok(RunnerFixture {
            admin,
            uac_enabled: value != 0,
            elevated,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_service_is_a_service_account() {
        assert_eq!(
            classify("S-1-5-20", ELEVATION_TYPE_DEFAULT, false),
            (AdminKind::Service, false)
        );
        assert_eq!(
            classify("S-1-5-18", ELEVATION_TYPE_DEFAULT, true),
            (AdminKind::Service, true)
        );
    }

    #[test]
    fn a_filtered_token_is_the_split_token_fixture() {
        assert_eq!(
            classify("S-1-5-21-1-2-3-1001", ELEVATION_TYPE_LIMITED, false),
            (AdminKind::SplitTokenAdmin, false)
        );
    }

    #[test]
    fn a_full_linked_token_is_split_but_elevated() {
        assert_eq!(
            classify("S-1-5-21-1-2-3-1001", ELEVATION_TYPE_FULL, true),
            (AdminKind::SplitTokenAdmin, true)
        );
    }

    #[test]
    fn an_unfiltered_elevated_token_is_a_plain_administrator() {
        assert_eq!(
            classify("S-1-5-21-1-2-3-1001", ELEVATION_TYPE_DEFAULT, true),
            (AdminKind::PlainAdmin, true)
        );
    }

    #[test]
    fn an_unfiltered_unelevated_token_is_a_standard_user() {
        assert_eq!(
            classify("S-1-5-21-1-2-3-1001", ELEVATION_TYPE_DEFAULT, false),
            (AdminKind::Standard, false)
        );
    }

    #[test]
    fn only_the_medium_integrity_split_token_shape_passes() {
        let kinds = [
            AdminKind::SplitTokenAdmin,
            AdminKind::PlainAdmin,
            AdminKind::Standard,
            AdminKind::Service,
        ];
        let mut passing = 0;
        for admin in kinds {
            for uac_enabled in [false, true] {
                for elevated in [false, true] {
                    let fixture = RunnerFixture {
                        admin,
                        uac_enabled,
                        elevated,
                    };
                    if fixture.is_medium_integrity_split_token() {
                        passing += 1;
                        assert_eq!(admin, AdminKind::SplitTokenAdmin);
                        assert!(uac_enabled);
                        assert!(!elevated);
                    }
                }
            }
        }
        assert_eq!(
            passing, 1,
            "exactly one (admin, uac_enabled, elevated) combination must pass"
        );
    }

    #[test]
    fn the_display_names_every_field() {
        let fixture = RunnerFixture {
            admin: AdminKind::SplitTokenAdmin,
            uac_enabled: true,
            elevated: false,
        };
        let text = fixture.to_string();
        assert!(text.contains("split-token administrator"));
        assert!(text.contains("UAC enabled"));
        assert!(text.contains("medium integrity"));

        let fixture = RunnerFixture {
            admin: AdminKind::PlainAdmin,
            uac_enabled: false,
            elevated: true,
        };
        let text = fixture.to_string();
        assert!(text.contains("plain administrator (no linked token)"));
        assert!(text.contains("UAC disabled"));
        assert!(text.contains("elevated"));
    }

    /// Keeps the platform-neutral constants in lockstep with the `windows`
    /// crate's own `TOKEN_ELEVATION_TYPE` values, so a version bump that
    /// renumbers them cannot silently desync `classify` from `win32`.
    #[cfg(windows)]
    #[test]
    fn the_elevation_type_consts_match_the_windows_crate() {
        use windows::Win32::Security::{
            TokenElevationTypeDefault, TokenElevationTypeFull, TokenElevationTypeLimited,
        };

        assert_eq!(ELEVATION_TYPE_DEFAULT, TokenElevationTypeDefault.0);
        assert_eq!(ELEVATION_TYPE_FULL, TokenElevationTypeFull.0);
        assert_eq!(ELEVATION_TYPE_LIMITED, TokenElevationTypeLimited.0);
    }
}
