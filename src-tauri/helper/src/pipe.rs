//! The named-pipe server, its security descriptor, peer authentication and the
//! request loop (ADR-015 decisions 3, 4 and 6).
//!
//! **The helper is the server and the app is the client**, which is the one
//! thing in this phase most likely to be got backwards. Creating the pipe is the
//! security-sensitive act — the creator sets the DACL and owns the object — and
//! it belongs on the high-integrity side. Were the app the server, an elevated
//! helper would be taking commands from an object created at medium integrity,
//! and a squatter that won the race would be feeding requests to an
//! administrator process. With the helper as server a squatter instead makes
//! `CreateNamedPipeW` fail on `FILE_FLAG_FIRST_PIPE_INSTANCE` and the helper
//! aborts: the failure mode is denial of service, not escalation. It also points
//! impersonation the safe way round, since the side being impersonated is the
//! less privileged one.
//!
//! The order of operations is itself a control. The root is pinned **before the
//! pipe exists**, so this process's authority is fixed before a single
//! attacker-influenced byte has been read (ADR-015 decision 6). Then the pipe is
//! created, then one client is admitted, then that client is authenticated, and
//! only then is a frame parsed.
//!
//! What none of this buys is stated in ADR-015 rather than implied here:
//! Microsoft does not treat same-desktop elevation as a security boundary. These
//! checks buy consent, scope and auditability against confused-deputy mistakes
//! and same-user squatting; they do not defend against local malware that has
//! already reached the user's session.
//!
//! Per ADR-011 this file compiles only in the Windows CI job.
#![allow(unsafe_code)]
// `unsafe_code` is denied crate-wide and opted into here because a named pipe,
// a security descriptor and a token cannot be reached from safe Rust. Every
// `unsafe` block wraps a single documented Win32 call whose pointers are stack
// locals or `Vec` buffers that outlive it, and each carries a SAFETY note.
// Signatures were read from `windows` 0.62.2.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::process::ExitCode;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING,
    ERROR_MORE_DATA, ERROR_NO_DATA, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, HANDLE, HLOCAL,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    EqualSid, GetTokenInformation, RevertToSelf, TokenUser, PSECURITY_DESCRIPTOR,
    SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    GetNamedPipeClientSessionId, ImpersonateNamedPipeClient, NAMED_PIPE_MODE,
    PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, GetProcessTimes,
    OpenProcess, OpenProcessToken, OpenThreadToken, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::System::IO::{CancelIo, GetOverlappedResult, OVERLAPPED};

use crate::args::LaunchArgs;
use crate::exec::Executor;
use crate::fs::PrivilegedFs;
use crate::protocol::{
    Cancel, ErrorCode, ErrorFrame, Frame, FrameDecoder, FrameKind, Hello, OpResult, Request,
    Response, MAX_FRAME_BYTES, PROTOCOL_VERSION,
};
use crate::state::{Disposition, Session};
use crate::winfs::WinFs;

/// How long the helper waits with nothing to do before giving up. A helper is
/// launched for one task and the app drives it immediately; half an hour is a
/// backstop against an elevated process outliving the window that asked for it,
/// not a capacity target.
const IDLE_TIMEOUT_MS: u32 = 30 * 60 * 1000;

/// How long the helper waits for its one client to arrive. Short, because the
/// app connects as soon as `ShellExecuteEx` returns; a long wait would just be a
/// longer window for a squatter to try the name.
const CONNECT_TIMEOUT_MS: u32 = 60 * 1000;

/// Exactly the rights a pipe client needs, and not one bit more.
///
/// `FILE_GENERIC_WRITE` is emphatically **not** used here.
/// `FILE_CREATE_PIPE_INSTANCE` and `FILE_APPEND_DATA` are the same bit
/// (`0x0004`), and `FILE_GENERIC_WRITE` includes it — so granting generic write
/// would let any same-user medium-integrity process create a *second instance*
/// of this pipe and serve the app itself. The mask below is
/// `FILE_READ_DATA | FILE_WRITE_DATA | FILE_READ_ATTRIBUTES |
/// FILE_WRITE_ATTRIBUTES | SYNCHRONIZE`, with `0x0004` deliberately absent. This
/// produces a pipe that works flawlessly either way, which is why ADR-015
/// decision 3 records it and why the Windows job asserts a second
/// `CreateNamedPipeW` from the same token returns `ERROR_ACCESS_DENIED`.
const CLIENT_ACCESS_MASK: u32 = 0x0010_0183;

/// The security descriptor, as SDDL.
///
/// `D:P` — a protected DACL with exactly one ACE, for the user who launched us.
/// `S:(ML;;NW;;;ME)` — an explicit **medium** mandatory label. An object created
/// by a high-integrity process is labelled High by default, and the default
/// `NO_WRITE_UP` policy would then deny a medium-integrity client's writes
/// *regardless of the DACL*. Omitting this line passes every test on a machine
/// with UAC off and fails on every real user's machine, so it is not optional
/// (ADR-015 decision 3).
fn sddl_for(user_sid: &str) -> String {
    format!("D:P(A;;0x{CLIENT_ACCESS_MASK:08X};;;{user_sid})S:(ML;;NW;;;ME)")
}

/// Run one elevated session and return the process exit code.
///
/// Every failure path returns an [`ErrorCode`]'s distinct exit code, so a
/// failure that happens before the pipe is usable is still diagnosable from the
/// app, which holds the process handle and can read the code.
pub fn run(args: &LaunchArgs) -> ExitCode {
    // Authority first. If the root cannot be pinned the helper exits; there is
    // no fallback to a wider scope, by construction (ADR-015 decision 6).
    let executor = match Executor::pin(WinFs::new(), &args.root, args.op_class) {
        Ok(executor) => executor,
        Err(err) => {
            // The reason is printed; the path is not. Nothing outside the
            // pinned root is ever named in this process's output.
            eprintln!("omnispace-helper: the elevated root was refused ({err:?})");
            return exit(ErrorCode::BadLaunchArguments);
        }
    };

    let server = match Server::create(args) {
        Ok(server) => server,
        Err(code) => return exit(code),
    };
    match server.serve(args, &executor) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => exit(code),
    }
}

fn exit(code: ErrorCode) -> ExitCode {
    // `as u8` is safe: every variant's exit code is a small positive integer.
    ExitCode::from(code.exit_code() as u8)
}

// ---------------------------------------------------------------------------
// Handles
// ---------------------------------------------------------------------------

/// A kernel handle closed exactly once.
pub(crate) struct OwnedHandle(pub(crate) HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful create/open call and this is
        // the only place it is closed.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// A `LocalAlloc`-backed security descriptor.
struct LocalSecurityDescriptor(PSECURITY_DESCRIPTOR);

impl Drop for LocalSecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: the pointer came from
        // ConvertStringSecurityDescriptorToSecurityDescriptorW, which documents
        // LocalFree as the matching release, and is freed exactly once.
        unsafe {
            let _ = LocalFree(Some(HLOCAL(self.0 .0)));
        }
    }
}

/// Impersonation with a guaranteed `RevertToSelf`.
///
/// The revert lives in `Drop` rather than at the end of the function on purpose:
/// ADR-015 decision 4 requires that no error path can leave this process running
/// as its client, and a `?` in the middle of the SID comparison is exactly such
/// a path.
struct Impersonation;

impl Impersonation {
    fn begin(pipe: HANDLE) -> Result<Self, windows::core::Error> {
        // SAFETY: `pipe` is a connected server-end handle, which is the only
        // precondition ImpersonateNamedPipeClient has.
        unsafe { ImpersonateNamedPipeClient(pipe) }?;
        Ok(Self)
    }
}

impl Drop for Impersonation {
    fn drop(&mut self) {
        // SAFETY: this thread is impersonating because `begin` succeeded, and
        // RevertToSelf takes no arguments.
        unsafe {
            let _ = RevertToSelf();
        }
    }
}

// ---------------------------------------------------------------------------
// The server
// ---------------------------------------------------------------------------

struct Server {
    pipe: OwnedHandle,
    /// One manual-reset event, reused by every overlapped operation. Reuse is
    /// safe because this server is single-threaded and has at most one operation
    /// outstanding at a time — the same property the protocol enforces on
    /// requests.
    event: OwnedHandle,
}

impl Server {
    /// Create the pipe with the descriptor from [`sddl_for`], admit one client,
    /// and authenticate it.
    fn create(args: &LaunchArgs) -> Result<Self, ErrorCode> {
        let user_sid = own_user_sid().map_err(|err| {
            eprintln!("omnispace-helper: could not read this process's user ({err})");
            ErrorCode::PipeUnavailable
        })?;
        let descriptor = security_descriptor(&sddl_for(&user_sid)).map_err(|err| {
            eprintln!("omnispace-helper: could not build the pipe security descriptor ({err})");
            ErrorCode::PipeUnavailable
        })?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0 .0,
            bInheritHandle: false.into(),
        };

        let name = wide_z(&args.pipe_path());
        // SAFETY: `name` is NUL-terminated and outlives the call, and
        // `attributes` points at a descriptor that outlives it too. All other
        // arguments are documented flags and sizes.
        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                // FIRST_PIPE_INSTANCE is what turns a squatted name into a
                // failure here rather than a hijacked session later.
                PIPE_ACCESS_DUPLEX
                    | FILE_FLAG_FIRST_PIPE_INSTANCE
                    | FILE_FLAGS_AND_ATTRIBUTES(FILE_FLAG_OVERLAPPED.0),
                // Message mode both ways, and remote clients refused outright:
                // there is no scenario in which this pipe should be reachable
                // over the network.
                NAMED_PIPE_MODE(
                    PIPE_TYPE_MESSAGE.0
                        | PIPE_READMODE_MESSAGE.0
                        | PIPE_REJECT_REMOTE_CLIENTS.0
                        | PIPE_WAIT.0,
                ),
                // One instance, ever. A second connection is not a queue, it is
                // a second caller, and there is only one authorised caller.
                1,
                BUFFER_BYTES,
                BUFFER_BYTES,
                0,
                Some(std::ptr::from_ref(&attributes)),
            )
        };
        if pipe.is_invalid() {
            let err = windows::core::Error::from_thread();
            eprintln!("omnispace-helper: the pipe could not be created ({err})");
            return Err(ErrorCode::PipeUnavailable);
        }
        let pipe = OwnedHandle(pipe);

        // SAFETY: no security attributes, a manual-reset event, initially unset,
        // unnamed.
        let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(|err| {
            eprintln!("omnispace-helper: could not create the wait event ({err})");
            ErrorCode::PipeUnavailable
        })?;
        let server = Self {
            pipe,
            event: OwnedHandle(event),
        };

        server.accept()?;
        server.authenticate(args)?;
        Ok(server)
    }

    /// Wait for the one client.
    fn accept(&self) -> Result<(), ErrorCode> {
        let mut overlapped = OVERLAPPED {
            hEvent: self.event.0,
            ..Default::default()
        };
        // SAFETY: `overlapped` outlives the wait below, and its event is owned
        // by this server.
        let started = unsafe { ConnectNamedPipe(self.pipe.0, Some(&mut overlapped)) };
        if let Err(err) = &started {
            // A client that connected between CreateNamedPipeW and here is
            // already connected; that is success, not a race to retry.
            if win32_code(err) == Some(ERROR_PIPE_CONNECTED.0) {
                return Ok(());
            }
        }
        match self.finish(&overlapped, started, CONNECT_TIMEOUT_MS) {
            Io::Done(_) => Ok(()),
            Io::Timeout => Err(ErrorCode::IdleTimeout),
            Io::Closed => Err(ErrorCode::PeerRejected),
            Io::Oversized => Err(ErrorCode::MalformedFrame),
            Io::Failed(err) => {
                eprintln!("omnispace-helper: no client connected ({err})");
                Err(ErrorCode::PipeUnavailable)
            }
        }
    }

    /// The checks of ADR-015 decision 4, in order, all of them fatal.
    ///
    /// Their limits are recorded in the ADR so that nobody later designs around
    /// a check that does not exist: this process can confirm *which* process
    /// connected and *whose* token it holds, and nothing about what that process
    /// is. Binding the on-disk image to the running one needs code signing, and
    /// the app-side half of the handshake (the serving PID equals the process
    /// handle `ShellExecuteEx` returned) is what closes the residual window.
    fn authenticate(&self, args: &LaunchArgs) -> Result<(), ErrorCode> {
        let rejected = |reason: &str| {
            eprintln!("omnispace-helper: the peer was rejected ({reason})");
            ErrorCode::PeerRejected
        };

        let mut pid = 0u32;
        // SAFETY: `pid` is a valid out-parameter for the duration of the call.
        unsafe { GetNamedPipeClientProcessId(self.pipe.0, &mut pid) }
            .map_err(|_| rejected("the client process could not be identified"))?;
        if pid != args.caller_pid {
            return Err(rejected("the client is not the process that was launched"));
        }

        // A PID alone names whichever process holds it *now*. The creation time
        // is what makes it name the process the app told us about — without it,
        // a caller that exits and a new process that inherits its id would pass.
        // SAFETY: `pid` is a plain value; the returned handle is owned below.
        let peer = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .map(OwnedHandle)
            .map_err(|_| rejected("the client process could not be opened"))?;
        let mut created = Default::default();
        let (mut exited, mut kernel, mut user) = Default::default();
        // SAFETY: `peer` is open with query access and all four FILETIME
        // out-parameters are valid stack locals.
        unsafe { GetProcessTimes(peer.0, &mut created, &mut exited, &mut kernel, &mut user) }
            .map_err(|_| rejected("the client's creation time could not be read"))?;
        let created = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        if created != args.caller_created {
            return Err(rejected("the client's process id has been reused"));
        }

        // Session equality. An elevated helper and its caller are in the same
        // logon session; a connection from another one is not this app.
        let mut client_session = 0u32;
        // SAFETY: `client_session` is a valid out-parameter.
        unsafe { GetNamedPipeClientSessionId(self.pipe.0, &mut client_session) }
            .map_err(|_| rejected("the client's session could not be read"))?;
        let peer_session = session_of(pid).map_err(|_| rejected("the client has no session"))?;
        // SAFETY: GetCurrentProcessId takes no arguments and cannot fail.
        let own_session = session_of(unsafe { GetCurrentProcessId() })
            .map_err(|_| rejected("this process has no session"))?;
        if client_session != peer_session || client_session != own_session {
            return Err(rejected("the client is in a different logon session"));
        }

        // Finally the token. Everything above identifies a process; this is the
        // only check that establishes *who* is on the other end.
        let guard = Impersonation::begin(self.pipe.0)
            .map_err(|_| rejected("the client could not be impersonated"))?;
        let mut thread_token = HANDLE(std::ptr::null_mut());
        // SAFETY: GetCurrentThread returns a pseudo-handle that needs no
        // release; `thread_token` is a valid out-parameter. `openasself` is
        // true so the open uses this process's own security context rather than
        // the impersonation token's, which is what the documentation requires
        // while impersonating a less privileged client.
        let opened = unsafe {
            OpenThreadToken(
                GetCurrentThread(),
                TOKEN_QUERY,
                true,
                std::ptr::from_mut(&mut thread_token),
            )
        };
        let client_sid = opened
            .map(|()| OwnedHandle(thread_token))
            .and_then(|token| token_user(token.0));
        // Back to our own context before anything else happens, including the
        // comparison and any error return.
        drop(guard);

        let client_sid = client_sid.map_err(|_| rejected("the client's user could not be read"))?;
        let own_sid =
            own_user_token().map_err(|_| rejected("this process's user is unreadable"))?;
        // SAFETY: both SIDs point into buffers that are alive for this call.
        let equal = unsafe { EqualSid(sid_of(&client_sid), sid_of(&own_sid)) }.is_ok();
        if !equal {
            return Err(rejected("the client runs as a different user"));
        }
        Ok(())
    }

    /// Read frames, feed the session, dispatch what it admits, write answers.
    ///
    /// Everything decidable without a pipe was decided before this function ran:
    /// [`Session`] owns ordering, uniqueness and concurrency, [`Executor`] owns
    /// path policy, containment and every refusal. What is left here is I/O and
    /// the mapping from a [`crate::state::Violation`] to an exit.
    fn serve<F: PrivilegedFs>(
        &self,
        args: &LaunchArgs,
        executor: &Executor<F>,
    ) -> Result<(), ErrorCode> {
        let mut session = Session::new(args.op_class);
        let mut decoder = FrameDecoder::new();
        let mut queue: VecDeque<Frame> = VecDeque::new();
        let mut buffer = vec![0u8; BUFFER_BYTES as usize];

        loop {
            let Some(frame) = queue.pop_front() else {
                match self.read(&mut buffer, IDLE_TIMEOUT_MS) {
                    Io::Done(0) | Io::Closed => {
                        // The app finished and closed its end. That is how a
                        // successful session ends: the helper exits when the
                        // task is complete.
                        let _ = self.disconnect();
                        return Ok(());
                    }
                    Io::Done(read) => {
                        decoder.push(&buffer[..read as usize]);
                        drain(&mut decoder, &mut queue)?;
                    }
                    Io::Timeout => return Err(ErrorCode::IdleTimeout),
                    // A message larger than the read buffer is by definition
                    // larger than MAX_FRAME_BYTES.
                    Io::Oversized => return Err(ErrorCode::MalformedFrame),
                    Io::Failed(err) => {
                        eprintln!("omnispace-helper: the pipe failed ({err})");
                        return Err(ErrorCode::MalformedFrame);
                    }
                }
                continue;
            };

            match frame.kind {
                FrameKind::Hello => {
                    let hello: Hello = self.decode(&frame)?;
                    if let Err(violation) = session.on_hello(&hello) {
                        return self.fail(violation.code, violation.reason);
                    }
                }
                FrameKind::Request => {
                    let request: Request = self.decode(&frame)?;
                    let disposition = match session.on_request(&request) {
                        Ok(disposition) => disposition,
                        Err(violation) => return self.fail(violation.code, violation.reason),
                    };
                    let result = match disposition {
                        // A cancel that is already buffered is honoured before
                        // the work starts. Execution is synchronous, so this is
                        // the only moment at which a cancel can mean anything —
                        // and honouring it here keeps `Session`'s one-in-flight
                        // rule intact rather than bending it.
                        Disposition::Run if cancels(queue.front(), request.id) => {
                            queue.pop_front();
                            let _ = session.on_cancel(request.id);
                            OpResult::Refused {
                                code: crate::protocol::RefusalCode::Cancelled,
                                message: "the caller cancelled this request".into(),
                            }
                        }
                        Disposition::Run => executor.run(&request.op),
                        Disposition::Refuse(code, message) => OpResult::Refused {
                            code,
                            message: message.into(),
                        },
                    };
                    if let Err(violation) = session.on_completed(request.id) {
                        return self.fail(violation.code, violation.reason);
                    }
                    self.send(
                        FrameKind::Response,
                        &Response {
                            id: request.id,
                            result,
                        },
                    )?;
                }
                FrameKind::Cancel => {
                    let cancel: Cancel = self.decode(&frame)?;
                    if let Err(violation) = session.on_cancel(cancel.id) {
                        return self.fail(violation.code, violation.reason);
                    }
                }
                // Response, Progress and Error are the helper's own vocabulary.
                // Receiving one means the peer is not the app.
                FrameKind::Response | FrameKind::Progress | FrameKind::Error => {
                    return self.fail(
                        ErrorCode::ProtocolViolation,
                        "the peer sent a frame only a helper may send",
                    )
                }
            }
        }
    }

    fn decode<T: for<'de> serde::Deserialize<'de>>(&self, frame: &Frame) -> Result<T, ErrorCode> {
        match frame.decode::<T>() {
            Ok(value) => Ok(value),
            Err(err) => {
                let _ = self.fail::<()>(err.code(), "the frame could not be parsed");
                Err(err.code())
            }
        }
    }

    /// Report a session-fatal problem and end the session.
    ///
    /// At most one [`ErrorFrame`] is ever written, and the pipe closes after it.
    /// A best-effort write: if the peer has already gone, the exit code is still
    /// the answer.
    fn fail<T>(&self, code: ErrorCode, reason: &str) -> Result<T, ErrorCode> {
        let frame = ErrorFrame {
            code,
            message: reason.into(),
            expected_protocol: matches!(code, ErrorCode::ProtocolMismatch)
                .then_some(PROTOCOL_VERSION),
        };
        let _ = self.send(FrameKind::Error, &frame);
        let _ = self.disconnect();
        Err(code)
    }

    fn send<T: serde::Serialize>(&self, kind: FrameKind, value: &T) -> Result<(), ErrorCode> {
        let bytes = Frame::encode(kind, value).map_err(|err| err.code())?;
        let mut written = 0usize;
        while written < bytes.len() {
            match self.write(&bytes[written..]) {
                Io::Done(0) | Io::Closed => return Err(ErrorCode::MalformedFrame),
                Io::Done(count) => written += count as usize,
                Io::Timeout => return Err(ErrorCode::IdleTimeout),
                Io::Oversized => return Err(ErrorCode::MalformedFrame),
                Io::Failed(_) => return Err(ErrorCode::MalformedFrame),
            }
        }
        Ok(())
    }

    fn disconnect(&self) -> Result<(), windows::core::Error> {
        // SAFETY: `self.pipe` is a live server-end handle.
        unsafe { DisconnectNamedPipe(self.pipe.0) }
    }

    // -- overlapped plumbing ------------------------------------------------

    fn read(&self, buffer: &mut [u8], timeout_ms: u32) -> Io {
        let mut overlapped = OVERLAPPED {
            hEvent: self.event.0,
            ..Default::default()
        };
        // SAFETY: `buffer` and `overlapped` both outlive the wait in `finish`,
        // which either completes or cancels the operation before returning. The
        // byte count is collected from GetOverlappedResult, which is why the
        // synchronous out-parameter is `None`.
        let started = unsafe { ReadFile(self.pipe.0, Some(buffer), None, Some(&mut overlapped)) };
        self.finish(&overlapped, started, timeout_ms)
    }

    fn write(&self, bytes: &[u8]) -> Io {
        let mut overlapped = OVERLAPPED {
            hEvent: self.event.0,
            ..Default::default()
        };
        // SAFETY: as `read`, with a borrowed source buffer.
        let started = unsafe { WriteFile(self.pipe.0, Some(bytes), None, Some(&mut overlapped)) };
        self.finish(&overlapped, started, IDLE_TIMEOUT_MS)
    }

    /// Turn a started overlapped operation into an outcome, waiting at most
    /// `timeout_ms` and cancelling rather than leaking the operation if that
    /// expires.
    fn finish(
        &self,
        overlapped: &OVERLAPPED,
        started: windows::core::Result<()>,
        timeout_ms: u32,
    ) -> Io {
        if let Err(err) = started {
            match win32_code(&err) {
                Some(code) if code == ERROR_IO_PENDING.0 => {
                    // SAFETY: the event is owned by this server and no other
                    // operation is outstanding.
                    match unsafe { WaitForSingleObject(self.event.0, timeout_ms) } {
                        WAIT_OBJECT_0 => {}
                        WAIT_TIMEOUT => {
                            self.cancel();
                            return Io::Timeout;
                        }
                        _ => {
                            self.cancel();
                            return Io::Failed(windows::core::Error::from_thread());
                        }
                    }
                }
                Some(code) if is_closed(code) => return Io::Closed,
                Some(code) if code == ERROR_MORE_DATA.0 => return Io::Oversized,
                _ => return Io::Failed(err),
            }
        }
        let mut transferred = 0u32;
        // SAFETY: the operation has completed or been signalled, and
        // `overlapped` is the same structure it was started with.
        match unsafe {
            GetOverlappedResult(
                self.pipe.0,
                std::ptr::from_ref(overlapped),
                &mut transferred,
                false,
            )
        } {
            Ok(()) => Io::Done(transferred),
            Err(err) => match win32_code(&err) {
                Some(code) if is_closed(code) => Io::Closed,
                Some(code) if code == ERROR_MORE_DATA.0 => Io::Oversized,
                _ => Io::Failed(err),
            },
        }
    }

    fn cancel(&self) {
        // SAFETY: cancelling this thread's outstanding I/O on a handle it owns.
        unsafe {
            let _ = CancelIo(self.pipe.0);
        }
    }
}

/// Room for the largest legal frame plus its 5-byte header, and nothing beyond
/// that: anything larger is refused rather than buffered.
const BUFFER_BYTES: u32 = (MAX_FRAME_BYTES + 5) as u32;

/// The outcome of one overlapped operation.
enum Io {
    Done(u32),
    /// The peer closed its end.
    Closed,
    /// A message larger than the buffer, which is larger than the frame ceiling.
    Oversized,
    Timeout,
    Failed(windows::core::Error),
}

fn is_closed(code: u32) -> bool {
    code == ERROR_BROKEN_PIPE.0 || code == ERROR_PIPE_NOT_CONNECTED.0 || code == ERROR_NO_DATA.0
}

/// Pull every complete frame out of the decoder. A codec error is fatal to the
/// session — an oversized length prefix is rejected on the header alone, before
/// anything is allocated from it.
fn drain(decoder: &mut FrameDecoder, queue: &mut VecDeque<Frame>) -> Result<(), ErrorCode> {
    loop {
        match decoder.next_frame() {
            Ok(Some(frame)) => queue.push_back(frame),
            Ok(None) => return Ok(()),
            Err(err) => return Err(err.code()),
        }
    }
}

/// Is the next buffered frame a cancel for `id`?
fn cancels(next: Option<&Frame>, id: u64) -> bool {
    next.is_some_and(|frame| {
        frame.kind == FrameKind::Cancel
            && frame.decode::<Cancel>().is_ok_and(|cancel| cancel.id == id)
    })
}

// ---------------------------------------------------------------------------
// Tokens and SIDs
// ---------------------------------------------------------------------------

/// This process's own `TOKEN_USER`, as an 8-byte-aligned buffer.
///
/// The helper is elevated but is still *the same user* as the app — a split
/// token shares its user SID — so this is also the SID the DACL is written for
/// and the SID the client is compared against.
fn own_user_token() -> Result<Vec<u64>, windows::core::Error> {
    let mut token = HANDLE(std::ptr::null_mut());
    // SAFETY: GetCurrentProcess returns a pseudo-handle needing no release, and
    // `token` is a valid out-parameter.
    unsafe {
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY,
            std::ptr::from_mut(&mut token),
        )
    }?;
    token_user(OwnedHandle(token).0)
}

pub(crate) fn own_user_sid() -> Result<String, windows::core::Error> {
    let buffer = own_user_token()?;
    let mut raw = std::ptr::null_mut::<u16>();
    // SAFETY: the SID points into `buffer`, which is alive for the call;
    // `ConvertSidToStringSidW` allocates the result with LocalAlloc.
    unsafe {
        ConvertSidToStringSidW(
            sid_of(&buffer),
            std::ptr::from_mut(&mut raw).cast::<windows::core::PWSTR>(),
        )
    }?;
    // SAFETY: on success `raw` points at a NUL-terminated wide string this
    // process now owns.
    let text = unsafe { wide_from(raw) };
    // SAFETY: freeing exactly what ConvertSidToStringSidW allocated, once.
    unsafe {
        let _ = LocalFree(Some(HLOCAL(raw.cast::<c_void>())));
    }
    Ok(text)
}

/// `GetTokenInformation(TokenUser)`, with the two-call length dance.
///
/// The buffer is `u64`-backed because `TOKEN_USER` holds a pointer and must be
/// aligned to it; a `Vec<u8>` is only byte-aligned and would be undefined
/// behaviour to read as one.
fn token_user(token: HANDLE) -> Result<Vec<u64>, windows::core::Error> {
    let mut needed = 0u32;
    // SAFETY: the first call is expected to fail with ERROR_INSUFFICIENT_BUFFER
    // and exists only to learn the size; no buffer is passed.
    let probe = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if let Err(err) = probe {
        if win32_code(&err) != Some(ERROR_INSUFFICIENT_BUFFER.0) {
            return Err(err);
        }
    }
    let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
    // SAFETY: `buffer` is at least `needed` bytes and correctly aligned for
    // TOKEN_USER, and the length passed is its true byte length.
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast::<c_void>()),
            needed,
            &mut needed,
        )
    }?;
    Ok(buffer)
}

/// The SID inside a `TOKEN_USER` buffer produced by [`token_user`].
fn sid_of(buffer: &[u64]) -> windows::Win32::Security::PSID {
    // SAFETY: the buffer was filled by GetTokenInformation(TokenUser), so it
    // begins with a TOKEN_USER whose SID points into the same allocation.
    unsafe { (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid }
}

fn session_of(pid: u32) -> Result<u32, windows::core::Error> {
    let mut session = 0u32;
    // SAFETY: `session` is a valid out-parameter.
    unsafe { ProcessIdToSessionId(pid, &mut session) }?;
    Ok(session)
}

/// Parse an SDDL string into a `LocalAlloc`-backed descriptor.
///
/// Building the descriptor from SDDL rather than assembling an ACL by hand is
/// deliberate: the ACE ordering, the ACL header sizes and the SACL placement are
/// all things a hand-rolled builder gets subtly wrong in ways that still produce
/// a working pipe.
fn security_descriptor(sddl: &str) -> Result<LocalSecurityDescriptor, windows::core::Error> {
    let wide = wide_z(sddl);
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    // SAFETY: `wide` is NUL-terminated and outlives the call; `descriptor` is a
    // valid out-parameter and the size out-parameter is not wanted.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(wide.as_ptr()),
            SDDL_REVISION_1,
            std::ptr::from_mut(&mut descriptor),
            None,
        )
    }?;
    Ok(LocalSecurityDescriptor(descriptor))
}

// ---------------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------------

fn wide_z(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Read a NUL-terminated wide string the OS allocated.
///
/// # Safety
///
/// `ptr` must be a valid, NUL-terminated wide string.
unsafe fn wide_from(ptr: *const u16) -> String {
    let mut len = 0usize;
    // SAFETY: the caller guarantees a NUL terminator, so this walk stops.
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `len` characters were just confirmed readable.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
}

fn win32_code(err: &windows::core::Error) -> Option<u32> {
    let hr = err.code().0 as u32;
    // HRESULT_FROM_WIN32 packs the code into the low 16 bits with FACILITY_WIN32.
    (hr & 0xFFFF_0000 == 0x8007_0000).then_some(hr & 0xFFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bit that must not be there. `FILE_CREATE_PIPE_INSTANCE` and
    /// `FILE_APPEND_DATA` share `0x0004`, so a mask that included it would let a
    /// same-user medium-integrity process stand up a second instance of this
    /// pipe (ADR-015 decision 3).
    #[test]
    fn the_client_mask_cannot_create_a_pipe_instance() {
        assert_eq!(CLIENT_ACCESS_MASK & 0x0000_0004, 0);
        assert_eq!(CLIENT_ACCESS_MASK, 0x0010_0183);
    }

    /// The medium mandatory label is what makes this work with UAC on. Omitting
    /// it produces a pipe that passes every test on a machine where UAC is off.
    #[test]
    fn the_descriptor_carries_a_medium_label_and_one_ace() {
        let sddl = sddl_for("S-1-5-21-1-2-3-1001");
        assert_eq!(
            sddl,
            "D:P(A;;0x00100183;;;S-1-5-21-1-2-3-1001)S:(ML;;NW;;;ME)"
        );
    }
}
