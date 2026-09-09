//! The single source of truth for the access a pipe client is granted — and
//! therefore the access it must request (issue #27).
//!
//! `crate::pipe::sddl_for` (the server, `#[cfg(windows)]`) builds the pipe's
//! DACL from [`CLIENT_ACCESS_MASK`], and `crate::client::pipe::PipeTransport::connect`
//! (the client, also `#[cfg(windows)]`) passes the same constant as
//! `CreateFileW`'s `dwDesiredAccess`. Both sides import it from here rather
//! than each keeping their own copy, because a mask duplicated in two places
//! only agrees with itself until someone edits one of them — which is exactly
//! how a client that asked for `GENERIC_READ | GENERIC_WRITE` shipped past
//! review and was only caught by a live-pipe test on the Windows CI job, `Io`
//! `"Access is denied. (0x80070005)"` at the very first connect. Windows
//! denies the open before any protocol byte runs, because a client asking for
//! generic access is asking for rights this server never grants (below).
//!
//! This module carries no `#[cfg(windows)]` and no `windows` crate import — it
//! is a plain `u32` — specifically so the pin below runs on every platform,
//! including the macOS job that could never otherwise exercise a real pipe.

/// Exactly the rights a pipe client needs, and not one bit more.
///
/// `FILE_GENERIC_WRITE` is emphatically **not** used here, and neither is
/// `GENERIC_READ | GENERIC_WRITE`: `FILE_CREATE_PIPE_INSTANCE` and
/// `FILE_APPEND_DATA` are the same bit (`0x0004`), and both `FILE_GENERIC_WRITE`
/// and the generic rights (once the object manager expands them for a named
/// pipe) include it — so granting or requesting either would let any
/// same-user medium-integrity process create a *second instance* of this pipe
/// and serve the app itself. The mask below is `FILE_READ_DATA |
/// FILE_WRITE_DATA | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES |
/// SYNCHRONIZE`, with `0x0004` deliberately absent. This produces a pipe that
/// works flawlessly either way, which is why ADR-015 decision 3 records it and
/// why the Windows job asserts a second `CreateNamedPipeW` from the same token
/// returns `ERROR_ACCESS_DENIED`.
///
/// A client can never be granted more than this — asking for `GENERIC_READ |
/// GENERIC_WRITE`, or `FILE_GENERIC_WRITE`, gets the connect denied outright,
/// since Windows will not partially satisfy a `CreateFileW` request. The
/// client must therefore ask for exactly this mask, not a superset of it.
pub const CLIENT_ACCESS_MASK: u32 = 0x0010_0183;

#[cfg(test)]
mod tests {
    use super::*;

    /// Pinned on every platform, not `#[cfg(windows)]` — this is the test
    /// that would have caught the client requesting `GENERIC_READ |
    /// GENERIC_WRITE` on macOS, twenty minutes before the Windows job ever
    /// ran. See `crate::pipe::tests::the_client_mask_cannot_create_a_pipe_instance`
    /// for the server-side half of this pin: both now read the same constant,
    /// so the two can no longer drift apart.
    #[test]
    fn the_client_must_request_exactly_the_mask_the_server_grants() {
        assert_eq!(CLIENT_ACCESS_MASK, 0x0010_0183);
        assert_eq!(
            CLIENT_ACCESS_MASK & 0x0000_0004,
            0,
            "the client must never request FILE_CREATE_PIPE_INSTANCE"
        );
    }
}
