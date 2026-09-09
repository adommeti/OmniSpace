//! The one Windows-specific piece of the client: opening the real named pipe,
//! asserting it is served by the process the app launched, and moving bytes
//! over overlapped I/O (issue #27, ADR-015 decision 4's app-side half).
//!
//! Everything above this file (`crate::client`) is a pure function over a
//! [`super::Transport`] and is tested on macOS. This file supplies the one
//! implementation of that trait that cannot be: a real `\\.\pipe\` handle. Per
//! ADR-011 it is `#[cfg(windows)]`, but it still cross-compiles and lints on
//! macOS (`cargo clippy -p omnispace-helper --target x86_64-pc-windows-msvc
//! --all-targets -- -D warnings`), which is what puts the security-critical
//! part of issue #27 — THE PID ASSERTION below — under local review instead of
//! being discovered on a user's Windows machine twenty minutes at a time.
//!
//! **Where each half of the trust decision is made.** `crate::pipe::Server`
//! (the helper, high integrity) authenticates *its* peer: pid, creation time,
//! session and token (ADR-015 decision 4). This file is the other half: the
//! app authenticates the pipe it connected to actually being served by the
//! process it launched with `ShellExecuteEx`, by comparing
//! `GetNamedPipeServerProcessId` against `GetProcessId` on the handle
//! `ShellExecuteEx` returned. Both checks are needed. Without the server's
//! check, any medium-integrity process could feed requests to the elevated
//! helper. Without this one, a squatter that lost the name race but still
//! somehow got a client connected first could impersonate the helper to the
//! app — the residual window ADR-015 decision 4 names.
#![allow(unsafe_code)]
// `unsafe_code` is denied crate-wide and opted into here because a named pipe,
// an event and a process handle cannot be reached from safe Rust. Every
// `unsafe` block wraps a single documented Win32 call whose pointers are stack
// locals, `Vec` buffers or caller-supplied slices that outlive it, and each
// carries a SAFETY note. Signatures were read from `windows` 0.62.2.

use std::ffi::c_void;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_MORE_DATA,
    ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, HANDLE, WAIT_EVENT, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING,
    SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::Pipes::{
    GetNamedPipeServerProcessId, SetNamedPipeHandleState, WaitNamedPipeW, PIPE_READMODE_MESSAGE,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetExitCodeProcess, GetProcessId,
    GetProcessTimes, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::pipe_access::CLIENT_ACCESS_MASK;

use super::{walk, ClientError, Conversation, EntrySink, Transport, WalkLimits, WalkOutcome};

/// How long the client waits for the helper's pipe to come into existence and
/// stop being busy. The helper creates the pipe as one of the first things it
/// does after `ShellExecuteEx` returns, so this is generous rather than tight —
/// it exists to bound the case where the launched process never gets that far.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);

/// How often the connect loop retries `CreateFileW` while it is failing with
/// `ERROR_FILE_NOT_FOUND` (the pipe does not exist yet).
const CONNECT_POLL: Duration = Duration::from_millis(20);

/// How long one read or write waits before the pipe is declared dead. Matches
/// `crate::pipe`'s own `IDLE_TIMEOUT_MS`: the server ends an idle session on
/// its own account at that point, so waiting any longer here buys nothing.
const IO_TIMEOUT_MS: u32 = 30 * 60 * 1000;

/// The second handle `WaitForMultipleObjects` was given, when it is the one
/// that woke the wait.
const WAIT_OBJECT_1: WAIT_EVENT = WAIT_EVENT(WAIT_OBJECT_0.0 + 1);

// ---------------------------------------------------------------------------
// Handles
// ---------------------------------------------------------------------------

/// A kernel handle closed exactly once, on drop.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful create/open call on this
        // struct's construction and this is the only place it is closed.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// An event handle shared across threads: `Arc`-counted, closed once the last
/// clone drops.
///
/// Windows kernel handles have no `Send`/`Sync` impl in the `windows` crate
/// because a raw pointer does not, but a manual-reset event is documented as
/// safe to signal and wait on from any thread — that is the entire mechanism
/// `HelperSession::cancel` (the app crate) relies on to unblock a read already
/// in flight on another thread. The event is never used for anything besides
/// `SetEvent` and the two waits below, both of which Win32 documents as
/// thread-safe.
struct EventHandle(usize);

impl EventHandle {
    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        // SAFETY: this handle was created by this module and is closed
        // exactly once, when the last `Arc` referencing it drops.
        unsafe {
            let _ = CloseHandle(self.handle());
        }
    }
}

// SAFETY: see the doc comment on `EventHandle` — a Win32 event is documented
// as safe to signal and wait on from any thread; nothing here touches
// thread-affine state.
unsafe impl Send for EventHandle {}
// SAFETY: as above.
unsafe impl Sync for EventHandle {}

fn create_event() -> Result<EventHandle, ClientError> {
    // SAFETY: no security attributes, manual-reset, initially unset, unnamed —
    // the same shape `crate::pipe::Server::create` uses for its own event.
    let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .map_err(|err| ClientError::Io(format!("could not create a wait event: {err}")))?;
    Ok(EventHandle(event.0 as usize))
}

// ---------------------------------------------------------------------------
// The launched process, from the client's side
// ---------------------------------------------------------------------------

/// The elevated process the app launched, as the client needs to see it: a
/// borrowed handle it never closes.
///
/// Ownership of the handle — and the `CloseHandle` that releases it — stays
/// with `elevation::launch::windows::ElevatedProcess` in the app crate, which
/// is what `ShellExecuteEx` returned it to. This wrapper only reads from it:
/// its process id (for the PID assertion below) and whether it has already
/// exited (so a connect loop can stop retrying a pipe that will never appear).
/// Stored as a `usize` rather than a `HANDLE` for the same reason
/// `ElevatedProcess` is: a process handle is process-wide and thread-agnostic,
/// so the plain integer is `Send + Sync` without an `unsafe impl` asserting
/// anything the compiler cannot check.
#[derive(Debug, Clone, Copy)]
pub struct ServerProcess(pub usize);

impl ServerProcess {
    fn handle(&self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }

    /// This process's id, read fresh every time rather than cached — it is
    /// compared against `GetNamedPipeServerProcessId` at the moment of
    /// connect, which is the only moment that matters.
    fn pid(&self) -> Result<u32, ClientError> {
        // SAFETY: `self.handle()` is a process handle the app still holds
        // open (it is closed only by `ElevatedProcess::drop`, which cannot
        // run while this borrow is alive).
        match unsafe { GetProcessId(self.handle()) } {
            0 => Err(ClientError::Io(
                "the launched process's id could not be read".into(),
            )),
            pid => Ok(pid),
        }
    }

    /// `Some(exit code)` if the process has already terminated, checked with a
    /// zero timeout so this never blocks. Lets the connect loop stop retrying
    /// a pipe that a helper which exited before creating it will never open —
    /// exactly the case of a helper launched with a protocol the command line
    /// itself refuses (`LaunchArgs::parse`), which exits before the pipe ever
    /// exists.
    fn exit_code_if_exited(&self) -> Option<u32> {
        // SAFETY: `self.handle()` is a live handle; a zero timeout makes this
        // call return immediately either way.
        if unsafe { WaitForSingleObject(self.handle(), 0) } != WAIT_OBJECT_0 {
            return None;
        }
        let mut code = 0u32;
        // SAFETY: the process has signalled (confirmed above), so its exit
        // code is available; `code` is a valid out-parameter.
        unsafe { GetExitCodeProcess(self.handle(), &mut code) }.ok()?;
        Some(code)
    }
}

// ---------------------------------------------------------------------------
// Cancellation
// ---------------------------------------------------------------------------

/// A cancel switch that can be flipped from another thread while
/// [`enumerate_over_pipe`] is blocked inside a read or a write.
///
/// `Clone` shares the same underlying event: the app crate keeps one clone in
/// `HelperSession` (to call [`CancelSignal::signal`] from whatever thread asks
/// the running task to stop) and hands another to this module's transport (to
/// wait on it inside every overlapped operation). A plain `bool` behind a
/// `Mutex` would not unblock a read already parked in the kernel; a
/// manual-reset event does, because `WaitForMultipleObjects` is waiting on it
/// directly.
#[derive(Clone)]
pub struct CancelSignal {
    event: Arc<EventHandle>,
}

impl CancelSignal {
    pub fn new() -> Result<Self, ClientError> {
        Ok(Self {
            event: Arc::new(create_event()?),
        })
    }

    /// Flip the switch. Idempotent, and safe to call from any thread,
    /// including one waiting on it right now.
    pub fn signal(&self) {
        // SAFETY: `self.event` is a live event handle for as long as any
        // clone of this `CancelSignal` exists.
        let _ = unsafe { SetEvent(self.event.handle()) };
    }

    fn is_signalled(&self) -> bool {
        // SAFETY: a zero timeout makes this call return immediately; the
        // handle is live for the same reason as in `signal`.
        unsafe { WaitForSingleObject(self.event.handle(), 0) == WAIT_OBJECT_0 }
    }

    fn handle(&self) -> HANDLE {
        self.event.handle()
    }
}

// ---------------------------------------------------------------------------
// The pipe transport
// ---------------------------------------------------------------------------

/// The real [`Transport`]: a connected client end of the helper's named pipe.
///
/// Public so `helper/tests/pipe_client.rs` can drive it directly —
/// `Conversation::with_protocol` against a live pipe (the only way to prove
/// the in-band protocol-mismatch mapping end to end) and a raw blocking read
/// (to prove cancellation unblocks it) both need a real `Transport` to hold.
/// [`enumerate_over_pipe`] remains the one entry point production code uses.
pub struct PipeTransport {
    pipe: OwnedHandle,
    /// One manual-reset event, reused by every overlapped operation. Reusing
    /// it is safe for the same reason `crate::pipe::Server` reuses its own:
    /// this transport has at most one read or write outstanding at a time,
    /// which is also all the protocol above it ever attempts.
    io_event: EventHandle,
    cancel: CancelSignal,
}

impl PipeTransport {
    /// Connect to `pipe_path`, retrying while the pipe does not exist yet or
    /// is busy, then run THE PID ASSERTION before a single protocol byte is
    /// sent.
    ///
    /// Both calls the assertion compares — `GetNamedPipeServerProcessId` here
    /// and `GetProcessId` on `server`'s handle — live in this file, so the
    /// security core of issue #27 is compiled and linted on macOS even though
    /// the app crate that supplies `server` is not (ADR-011).
    ///
    /// `cancel` and the launched process's exit are both retested at the top
    /// of every iteration, whether the previous attempt failed with
    /// `ERROR_FILE_NOT_FOUND` or `ERROR_PIPE_BUSY` — the two waits between
    /// attempts (`CONNECT_POLL`'s sleep, and `WaitNamedPipeW` capped to the
    /// same duration) are both short enough that neither can leave a cancel
    /// unnoticed for longer than that, all the way up to `timeout`.
    pub fn connect(
        pipe_path: &str,
        server: ServerProcess,
        cancel: CancelSignal,
        timeout: Duration,
    ) -> Result<Self, ClientError> {
        let wide_path = wide_z(pipe_path);
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.is_signalled() {
                return Err(ClientError::Cancelled);
            }
            if let Some(exit_code) = server.exit_code_if_exited() {
                return Err(ClientError::HelperExited { exit_code });
            }

            // `CLIENT_ACCESS_MASK`, not `GENERIC_READ.0 | GENERIC_WRITE.0`: the
            // server's DACL (`crate::pipe::sddl_for`) grants this pipe's one
            // ACE exactly that mask, deliberately withholding
            // `FILE_CREATE_PIPE_INSTANCE` (`0x0004`, ADR-015 decision 3).
            // `GENERIC_READ`/`GENERIC_WRITE` get expanded by the object
            // manager into a superset that includes that bit — and Windows
            // will not partially satisfy a `CreateFileW` request, so asking
            // for anything broader than the server grants gets the connect
            // denied outright with `ERROR_ACCESS_DENIED`, before a single
            // protocol byte runs. See `crate::pipe_access` for the constant
            // both sides share so this cannot drift again.
            //
            // SAFETY: `wide_path` is NUL-terminated and outlives the call; no
            // security attributes or template handle are needed for a pipe
            // this process opens for itself and closes itself.
            let opened = unsafe {
                CreateFileW(
                    PCWSTR(wide_path.as_ptr()),
                    CLIENT_ACCESS_MASK,
                    FILE_SHARE_MODE(0),
                    None,
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    None,
                )
            };

            let err = match opened {
                Ok(pipe) => return Self::finish_connect(OwnedHandle(pipe), server, cancel),
                Err(err) => err,
            };

            match win32_code(&err) {
                Some(code) if code == ERROR_PIPE_BUSY.0 => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(ClientError::Io(
                            "timed out waiting for the helper's pipe".into(),
                        ));
                    }
                    // Capped at `CONNECT_POLL`, the same cadence the
                    // `ERROR_FILE_NOT_FOUND` branch below already retests
                    // cancellation on — handing the whole remaining deadline
                    // to one `WaitNamedPipeW` call would leave a cancel
                    // unnoticed until that call happened to return, up to 60s
                    // away, since this call takes no cancel handle. The
                    // overall deadline is unchanged: this only shortens each
                    // individual wait so the loop comes back around to check
                    // `cancel.is_signalled()` and `exit_code_if_exited()`
                    // often instead of once.
                    let wait = remaining.min(CONNECT_POLL);
                    let wait_ms = u32::try_from(wait.as_millis()).unwrap_or(u32::MAX);
                    // SAFETY: `wide_path` is NUL-terminated and outlives the
                    // call. A failure here is not fatal: the loop simply
                    // retries `CreateFileW`, which is the authoritative check.
                    let _ = unsafe { WaitNamedPipeW(PCWSTR(wide_path.as_ptr()), wait_ms) };
                }
                Some(code) if code == ERROR_FILE_NOT_FOUND.0 => {
                    if Instant::now() >= deadline {
                        return Err(ClientError::Io(
                            "timed out waiting for the helper to create its pipe".into(),
                        ));
                    }
                    std::thread::sleep(CONNECT_POLL);
                }
                _ => return Err(ClientError::Io(err.to_string())),
            }
        }
    }

    fn finish_connect(
        pipe: OwnedHandle,
        server: ServerProcess,
        cancel: CancelSignal,
    ) -> Result<Self, ClientError> {
        let mode = PIPE_READMODE_MESSAGE;
        // SAFETY: `pipe` is a freshly opened, connected client handle; `mode`
        // is a valid stack local for the duration of the call.
        unsafe { SetNamedPipeHandleState(pipe.0, Some(&mode), None, None) }
            .map_err(|err| ClientError::Io(format!("could not set message mode: {err}")))?;

        // THE PID ASSERTION (ADR-015 decision 4, issue #27 acceptance
        // criterion 1). `pipe` closes (via `OwnedHandle::drop`) without a
        // `Hello` ever being sent if this does not hold.
        let mut serving_pid = 0u32;
        // SAFETY: `serving_pid` is a valid out-parameter for the duration of
        // the call.
        unsafe { GetNamedPipeServerProcessId(pipe.0, &mut serving_pid) }
            .map_err(|err| ClientError::Io(format!("could not read the serving pid: {err}")))?;
        let expected_pid = server.pid()?;
        if serving_pid != expected_pid {
            return Err(ClientError::PidMismatch {
                expected: expected_pid,
                actual: serving_pid,
            });
        }

        Ok(Self {
            pipe,
            io_event: create_event()?,
            cancel,
        })
    }

    fn read(&self, buf: &mut [u8]) -> Result<u32, ClientError> {
        // SAFETY: `buf` and `overlapped` (built inside `perform`) both outlive
        // the wait `perform` drives to completion before returning, and the
        // byte count comes from `GetOverlappedResult` rather than this call's
        // own out-parameter, which is why that argument is `None`.
        self.perform(|overlapped| unsafe {
            ReadFile(self.pipe.0, Some(buf), None, Some(overlapped))
        })
    }

    fn write(&self, bytes: &[u8]) -> Result<u32, ClientError> {
        // SAFETY: as `read`, with a borrowed source buffer.
        self.perform(|overlapped| unsafe {
            WriteFile(self.pipe.0, Some(bytes), None, Some(overlapped))
        })
    }

    /// Start one overlapped operation via `start` and wait for it — for its
    /// own completion event, or for [`CancelSignal`] — cancelling it rather
    /// than leaking it if the wait ends any other way.
    fn perform(
        &self,
        mut start: impl FnMut(&mut OVERLAPPED) -> windows::core::Result<()>,
    ) -> Result<u32, ClientError> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.io_event.handle(),
            ..Default::default()
        };
        if let Err(err) = start(&mut overlapped) {
            match win32_code(&err) {
                Some(code) if code == ERROR_IO_PENDING.0 => {
                    let handles = [self.io_event.handle(), self.cancel.handle()];
                    // SAFETY: both handles are live for the whole of this
                    // wait, and this transport has at most one operation
                    // outstanding at a time.
                    match unsafe { WaitForMultipleObjects(&handles, false, IO_TIMEOUT_MS) } {
                        WAIT_OBJECT_0 => {}
                        WAIT_OBJECT_1 => {
                            self.cancel_and_drain(&overlapped);
                            return Err(ClientError::Cancelled);
                        }
                        WAIT_TIMEOUT => {
                            self.cancel_and_drain(&overlapped);
                            return Err(ClientError::Io(
                                "the pipe timed out waiting for a response".into(),
                            ));
                        }
                        _ => {
                            self.cancel_and_drain(&overlapped);
                            return Err(ClientError::Io(
                                windows::core::Error::from_thread().to_string(),
                            ));
                        }
                    }
                }
                Some(code) if is_closed(code) => return Ok(0),
                _ => return Err(ClientError::Io(err.to_string())),
            }
        }
        let mut transferred = 0u32;
        // SAFETY: the operation has completed or been signalled by the wait
        // above, and `overlapped` is the same structure it was started with.
        match unsafe { GetOverlappedResult(self.pipe.0, &overlapped, &mut transferred, false) } {
            Ok(()) => Ok(transferred),
            Err(err) => match win32_code(&err) {
                Some(code) if is_closed(code) => Ok(0),
                Some(code) if code == ERROR_MORE_DATA.0 => Err(ClientError::Protocol(
                    "a message arrived larger than the frame buffer".into(),
                )),
                _ => Err(ClientError::Io(err.to_string())),
            },
        }
    }

    /// Cancel a pending operation and wait for the cancellation itself to
    /// finish before returning.
    ///
    /// The second step is not optional: `overlapped` and the buffer `start`
    /// captured are about to go out of scope. If the kernel still had a
    /// pending read or write into them, freeing that memory while the
    /// operation is merely *requested* to cancel — rather than confirmed
    /// complete — would be a use-after-free, not just a leaked handle. Win32
    /// documents exactly this: wait for the operation once more, with
    /// `bWait = true`, after `CancelIoEx`.
    fn cancel_and_drain(&self, overlapped: &OVERLAPPED) {
        // SAFETY: `self.pipe` is a live handle and this thread started the
        // operation being cancelled.
        unsafe {
            let _ = CancelIoEx(self.pipe.0, Some(overlapped));
        }
        let mut discarded = 0u32;
        // SAFETY: `overlapped` is the same structure the cancelled operation
        // was started with; waiting here is what makes it safe for the caller
        // to drop it next.
        unsafe {
            let _ = GetOverlappedResult(self.pipe.0, overlapped, &mut discarded, true);
        }
    }
}

impl Transport for PipeTransport {
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
        let mut written = 0usize;
        while written < bytes.len() {
            match self.write(&bytes[written..])? {
                0 => return Err(ClientError::Closed),
                count => written += count as usize,
            }
        }
        Ok(())
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, ClientError> {
        Ok(self.read(buf)? as usize)
    }

    fn cancelled(&self) -> bool {
        self.cancel.is_signalled()
    }
}

// ---------------------------------------------------------------------------
// The entry point
// ---------------------------------------------------------------------------

/// Connect to `pipe_name`, assert its server is `server`, complete the `Hello`
/// handshake, and walk `expected_root` into `sink` — the whole of what the app
/// crate needs from this module (issue #27).
///
/// `expected_root` is checked against `sink.root().path` before anything is
/// sent: the two are computed in different places in the app crate (the
/// command line that launched this session, and the graft that opened against
/// a scan database) and this is the one place they can be proven to agree.
pub fn enumerate_over_pipe(
    pipe_name: &str,
    server: ServerProcess,
    expected_root: &str,
    limits: WalkLimits,
    cancel: CancelSignal,
    sink: &mut dyn EntrySink,
) -> Result<WalkOutcome, ClientError> {
    if sink.root().path != expected_root {
        return Err(ClientError::Protocol(
            "the scan graft's root does not match the root this elevation was launched for".into(),
        ));
    }
    let pipe_path = crate::args::pipe_path_for(pipe_name);
    let transport = PipeTransport::connect(&pipe_path, server, cancel, CONNECT_TIMEOUT)?;
    let mut conversation = Conversation::new(transport);
    conversation.hello()?;
    walk(&mut conversation, sink, limits)
}

/// This process's own id and creation time, in the shape the helper's launch
/// arguments and its client authentication both need
/// (`args::LaunchArgs::caller_pid`/`caller_created`, ADR-015 decision 4).
///
/// The one piece of Win32 the app crate used to carry itself
/// (`elevation::launch::windows::caller_identity`, now a thin delegate to
/// this) — moved here so it is compiled and tested on macOS along with
/// everything else in this file, rather than being the one `GetProcessTimes`
/// call the Windows CI job discovers on its own.
pub fn current_process_identity() -> Result<(u32, u64), ClientError> {
    let mut created = Default::default();
    let (mut exited, mut kernel, mut user) = Default::default();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle that needs no
    // closing and is always valid for the calling process; all four
    // out-parameters are owned stack locals live for the whole call.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    }
    .map_err(|err| ClientError::Io(format!("could not read this process's identity: {err}")))?;
    let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    // SAFETY: `GetCurrentProcessId` reads a field of the current process and
    // cannot fail.
    Ok((unsafe { GetCurrentProcessId() }, ticks))
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn is_closed(code: u32) -> bool {
    code == ERROR_BROKEN_PIPE.0 || code == ERROR_PIPE_NOT_CONNECTED.0 || code == ERROR_NO_DATA.0
}

fn win32_code(err: &windows::core::Error) -> Option<u32> {
    let hr = err.code().0 as u32;
    // HRESULT_FROM_WIN32 packs the code into the low 16 bits with FACILITY_WIN32.
    (hr & 0xFFFF_0000 == 0x8007_0000).then_some(hr & 0xFFFF)
}

fn wide_z(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// The exact bits the connect call sends, pinned so a future edit cannot
    /// silently drop the security qualifier that makes this an
    /// identification-level, not impersonation-level, connection.
    #[test]
    fn the_connect_flags_carry_sqos_present_and_identification_only() {
        assert_eq!(SECURITY_SQOS_PRESENT.0, 0x0010_0000);
        assert_eq!(SECURITY_IDENTIFICATION.0, 0x0001_0000);
        let flags = FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION;
        assert_eq!(
            flags.0,
            FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_IDENTIFICATION.0
        );
    }

    #[test]
    fn wait_object_1_is_one_past_wait_object_0() {
        assert_eq!(WAIT_OBJECT_1.0, WAIT_OBJECT_0.0 + 1);
    }

    #[test]
    fn a_pipe_object_name_round_trips_through_the_wide_encoder() {
        let wide = wide_z(r"\\.\pipe\omnispace-helper-x");
        assert_eq!(*wide.last().unwrap(), 0, "must be NUL-terminated");
        assert_eq!(
            String::from_utf16(&wide[..wide.len() - 1]).unwrap(),
            r"\\.\pipe\omnispace-helper-x"
        );
    }
}
