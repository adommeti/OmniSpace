//! Asserts that the process running the split-token/UAC peer-check tests is
//! actually the fixture ADR-015 "Windows validation required" assumes: a
//! split-token administrator with UAC enabled, running unelevated at medium
//! integrity. Without this, a plain administrator (UAC off, the built-in
//! `Administrator` account, or an admin account reached through a service
//! logon) passes the peer check's tests while the medium mandatory label on
//! the pipe's security descriptor never does anything — a false green.
//!
//! Off by default: `ghwindows01` runs as `NT AUTHORITY\NETWORK SERVICE`
//! today, and `.github/runner-setup/windows-runner-account.ps1` deliberately
//! keeps the PR runner account (`ghrunner`) a non-administrator in `Users`
//! only (see `.github/runner-setup/README.md`) — neither shape is this
//! fixture, so asserting it unconditionally would fail CI permanently rather
//! than catch a regression. Setting the `OMNISPACE_SPLIT_TOKEN_RUNNER`
//! repository variable to `1` (which this test reads via
//! `OMNISPACE_ASSERT_SPLIT_TOKEN_RUNNER`) turns the SKIP into a hard failure
//! naming the actual fixture, for a dedicated split-token-admin validation
//! runner or a manual on-box run.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use omnispace_helper::fixture::runner_admin_fixture;

const GATE: &str = "OMNISPACE_ASSERT_SPLIT_TOKEN_RUNNER";

#[test]
fn the_runner_is_a_split_token_administrator_with_uac_enabled() {
    match std::env::var(GATE)
        .ok()
        .filter(|v| !v.is_empty())
        .as_deref()
    {
        None => {
            eprintln!("SKIP: split-token/UAC fixture assertion not enabled ({GATE} unset)");
        }
        Some("1") => {
            let fixture =
                runner_admin_fixture().expect("read this process's token and HKLM EnableLUA");
            assert!(
                fixture.is_medium_integrity_split_token(),
                "{GATE}=1 but this runner is not the ADR-015 fixture: it is a \
                 {fixture}. The split-token/UAC tests would be a false green \
                 here. Either make the Windows runner a split-token \
                 administrator with UAC on running at medium integrity (see \
                 .github/runner-setup/README.md) or clear the \
                 OMNISPACE_SPLIT_TOKEN_RUNNER repository variable."
            );
        }
        Some(other) => panic!(
            "{GATE}={other:?} is not understood: set it to \"1\" to assert the \
             fixture, or leave it unset to skip"
        ),
    }
}
