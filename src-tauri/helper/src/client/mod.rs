//! The client half of the wire protocol `crate::pipe` serves — the app's side
//! of the conversation, kept beside the server it talks to so that the two
//! never drift (issue #27, ADR-015 decision 4's app-side half).
//!
//! Everything in this module is platform-neutral: it drives [`crate::protocol`]
//! frames over anything that can move bytes, which is [`Transport`] rather
//! than a named pipe. That is what makes the whole conversation — the Hello
//! handshake, one request in flight at a time, routing a [`Response`] by id,
//! turning an [`ErrorFrame`] into a typed [`ClientError`], and the
//! breadth-first walk that turns a tree of `EnumerateDir` calls into a
//! [`WalkOutcome`] — unit-tested on the development platform rather than
//! discovered on a user's Windows machine. The one part that cannot be: opening
//! a real named pipe, asserting the serving process is the one the app
//! launched, and moving bytes over overlapped I/O. That lives in
//! [`crate::client::pipe`], which is `#[cfg(windows)]` but still cross-compiles
//! and lints on macOS (ADR-011).
//!
//! **Where directory identity is decided.** This module never invents a node
//! id. [`Dir::key`] and [`Child::key`] are opaque `u64`s the [`EntrySink`]
//! hands back; the walk only ever queues what the sink gave it. That is
//! deliberate — id allocation belongs to whatever is about to write the row
//! into a scan database, which on the app side is `elevation::graft::ScanGraft`
//! and in these tests is a recording fake. The helper crate has no opinion
//! about SQLite ids and should not need one.

use std::collections::VecDeque;

use crate::protocol::{
    Cancel, DirEntry, ErrorCode, ErrorFrame, Frame, FrameDecoder, FrameKind, Hello, Op, OpResult,
    RefusalCode, Request, Response, MAX_FRAME_BYTES, MAX_REQUESTS_PER_SESSION, PROTOCOL_VERSION,
};

#[cfg(windows)]
pub mod pipe;

// ---------------------------------------------------------------------------
// Transport
// ---------------------------------------------------------------------------

/// Everything [`Conversation`] needs from the channel underneath it: move
/// bytes in each direction, and say whether the caller has asked to stop.
///
/// A trait rather than a concrete pipe type so the whole of the protocol
/// conversation above it — hello, request/response routing, error mapping, the
/// walk — is exercised on macOS against an in-memory fake, with the real named
/// pipe as the only implementation that cannot run here (`client::pipe`).
pub trait Transport {
    /// Write the whole of `bytes` or fail. Partial writes are the
    /// implementation's problem to retry, not the caller's.
    fn write_all(&mut self, bytes: &[u8]) -> Result<(), ClientError>;

    /// Read at least one byte into `buf`, returning how many arrived.
    /// `Ok(0)` means the peer closed its end of the channel.
    fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, ClientError>;

    /// Whether the caller has asked this conversation to stop. Checked between
    /// requests by [`walk`] and inside every blocking read by
    /// [`Conversation::request`], so a transport that can be cancelled from
    /// another thread (the real pipe) unblocks a read that is already in
    /// flight rather than waiting for the next poll.
    fn cancelled(&self) -> bool;
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Everything that can end one elevated conversation, on the client's side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    /// The helper answered with `ErrorFrame { code: ProtocolMismatch, .. }`, or
    /// exited with the protocol-mismatch code before the pipe ever opened.
    /// Both routes reach the same variant so the app has one place to turn
    /// this into "the helper does not match this build" (issue #27
    /// acceptance criterion 4).
    ProtocolMismatch { app: u32, helper: u32 },
    /// A session-fatal [`ErrorFrame`] the helper sent for any other reason.
    Helper { code: ErrorCode, message: String },
    /// A frame arrived that this side of the protocol never expects to
    /// receive — `Hello`, `Request` or `Cancel` from the helper, or a
    /// `Response` whose id does not match anything in flight.
    UnexpectedFrame(FrameKind),
    /// The peer closed the connection before a terminal answer arrived.
    Closed,
    /// The transport itself failed to move bytes.
    Io(String),
    /// A frame could not be encoded or decoded.
    Protocol(String),
    /// [`Transport::cancelled`] became true.
    Cancelled,
    /// The [`EntrySink`] refused to accept what the walk gave it.
    Sink(String),
    /// ADR-015 decision 4: the process serving the pipe was not the one this
    /// app launched. Windows-only in practice — only `client::pipe` can ever
    /// construct this — but the type carries no `cfg` so it can be matched
    /// uniformly by app-crate code that never touches Win32 directly.
    PidMismatch { expected: u32, actual: u32 },
    /// The helper process exited — with this code — before or during connect,
    /// so no conversation ever started.
    HelperExited { exit_code: u32 },
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProtocolMismatch { app, helper } => write!(
                f,
                "this build speaks protocol {app}; the helper answered with {helper}"
            ),
            Self::Helper { code, message } => write!(f, "the helper reported {code:?}: {message}"),
            Self::UnexpectedFrame(kind) => write!(f, "received an unexpected {kind:?} frame"),
            Self::Closed => write!(f, "the helper closed the connection"),
            Self::Io(message) => write!(f, "the pipe failed: {message}"),
            Self::Protocol(message) => write!(f, "the wire format was violated: {message}"),
            Self::Cancelled => write!(f, "the caller cancelled the conversation"),
            Self::Sink(message) => write!(f, "the scan could not accept what was enumerated: {message}"),
            Self::PidMismatch { expected, actual } => write!(
                f,
                "the process serving the pipe (pid {actual}) was not the one launched (pid {expected})"
            ),
            Self::HelperExited { exit_code } => {
                write!(f, "the helper exited with code {exit_code} before answering")
            }
        }
    }
}

impl std::error::Error for ClientError {}

// ---------------------------------------------------------------------------
// Conversation
// ---------------------------------------------------------------------------

/// One connection's worth of client-side protocol state: the Hello handshake,
/// then any number of one-at-a-time requests.
///
/// Ids increase strictly starting at 1, exactly what
/// [`crate::state::Session`] requires of its peer.
pub struct Conversation<T: Transport> {
    transport: T,
    decoder: FrameDecoder,
    protocol: u32,
    next_id: u64,
}

impl<T: Transport> Conversation<T> {
    /// A conversation that will announce this build's real protocol version.
    pub fn new(transport: T) -> Self {
        Self::with_protocol(transport, PROTOCOL_VERSION)
    }

    /// A conversation that announces `protocol` instead of this build's own.
    ///
    /// Test-only in spirit: production callers use [`Conversation::new`]. This
    /// exists so the protocol-mismatch path can be exercised against a real
    /// helper binary without building a second one (`helper/tests/pipe_client.rs`,
    /// where a live pipe is the only way to prove the mapping end to end).
    pub fn with_protocol(transport: T, protocol: u32) -> Self {
        Self {
            transport,
            decoder: FrameDecoder::new(),
            protocol,
            next_id: 1,
        }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn is_cancelled(&self) -> bool {
        self.transport.cancelled()
    }

    /// Send the opening frame. The helper answers nothing on success — the
    /// first frame back is either this conversation's own `Response` or, on a
    /// mismatch, an `ErrorFrame` — so this method only writes.
    pub fn hello(&mut self) -> Result<(), ClientError> {
        self.send(
            FrameKind::Hello,
            &Hello {
                protocol: self.protocol,
            },
        )
    }

    /// Send one `EnumerateDir` (or any other `Op`) and block for its terminal
    /// answer: a matching [`Response`], or a session-fatal [`ErrorFrame`]
    /// mapped to a [`ClientError`]. Advisory `Progress` frames are read and
    /// discarded, exactly as the protocol documents them.
    pub fn request(&mut self, op: Op) -> Result<OpResult, ClientError> {
        let id = self.next_id;
        self.next_id += 1;
        if let Err(err) = self.send(FrameKind::Request, &Request { id, op }) {
            return Err(self.stated_reason(err));
        }
        loop {
            let frame = self.next_frame()?;
            match frame.kind {
                FrameKind::Response => {
                    let response: Response = decode(&frame)?;
                    if response.id != id {
                        return Err(ClientError::Protocol(format!(
                            "response id {} does not match the request id {id}",
                            response.id
                        )));
                    }
                    return Ok(response.result);
                }
                FrameKind::Progress => continue,
                FrameKind::Error => {
                    let error: ErrorFrame = decode(&frame)?;
                    return Err(map_error_frame(error, self.protocol));
                }
                other => return Err(ClientError::UnexpectedFrame(other)),
            }
        }
    }

    /// Recover the reason a peer that has gone away gave for going away.
    ///
    /// A helper that ends the session — a protocol mismatch, an idle timeout —
    /// writes its `ErrorFrame` and then exits. Those two are one step from
    /// this side's point of view, so the next write can hit the closed handle
    /// before the error frame has been read. Reporting that as `Closed` would
    /// discard the only explanation the helper gave. Windows keeps what the
    /// server already wrote readable until it is drained, so drain it: a
    /// reason the helper actually stated always beats `Closed`. Anything else
    /// — a real write error, a cancellation — is returned untouched, and so is
    /// `Closed` itself when the helper left nothing behind.
    fn stated_reason(&mut self, closed: ClientError) -> ClientError {
        if closed != ClientError::Closed {
            return closed;
        }
        loop {
            match self.next_frame() {
                Ok(frame) if frame.kind == FrameKind::Error => {
                    return match decode::<ErrorFrame>(&frame) {
                        Ok(error) => map_error_frame(error, self.protocol),
                        Err(err) => err,
                    };
                }
                // A `Progress` or a late `Response` says nothing about why the
                // peer left; keep draining for the frame that does.
                Ok(_) => continue,
                Err(_) => return closed,
            }
        }
    }

    /// Abandon the request currently in flight. Fire-and-forget: the helper
    /// answers the abandoned request's `Response` as `Refused { Cancelled }`,
    /// which [`Conversation::request`] returns like any other refusal.
    pub fn cancel(&mut self, id: u64) -> Result<(), ClientError> {
        self.send(FrameKind::Cancel, &Cancel { id })
    }

    fn send<V: serde::Serialize>(&mut self, kind: FrameKind, value: &V) -> Result<(), ClientError> {
        let bytes = Frame::encode(kind, value).map_err(|e| ClientError::Protocol(e.to_string()))?;
        self.transport.write_all(&bytes)
    }

    fn next_frame(&mut self) -> Result<Frame, ClientError> {
        loop {
            match self.decoder.next_frame() {
                Ok(Some(frame)) => return Ok(frame),
                Ok(None) => {}
                Err(err) => return Err(ClientError::Protocol(err.to_string())),
            }
            if self.transport.cancelled() {
                return Err(ClientError::Cancelled);
            }
            // Room for the largest legal frame plus its header, same reasoning
            // as the server's own `BUFFER_BYTES` in `crate::pipe`: anything
            // larger is refused by the codec rather than ever being buffered.
            let mut buf = [0u8; MAX_FRAME_BYTES + 5];
            let read = self.transport.read_some(&mut buf)?;
            if read == 0 {
                return Err(ClientError::Closed);
            }
            self.decoder.push(&buf[..read]);
        }
    }
}

fn decode<V: for<'de> serde::Deserialize<'de>>(frame: &Frame) -> Result<V, ClientError> {
    frame
        .decode()
        .map_err(|err| ClientError::Protocol(err.to_string()))
}

fn map_error_frame(error: ErrorFrame, expected: u32) -> ClientError {
    match error.code {
        ErrorCode::ProtocolMismatch => ClientError::ProtocolMismatch {
            app: expected,
            helper: error.expected_protocol.unwrap_or(0),
        },
        other => ClientError::Helper {
            code: other,
            message: error.message,
        },
    }
}

// ---------------------------------------------------------------------------
// The walk
// ---------------------------------------------------------------------------

/// One directory the walk has queued, or is about to enumerate.
///
/// `key` is opaque to this module. It is whatever the [`EntrySink`] returned
/// for this directory when it was discovered (or, for the root, whatever
/// [`EntrySink::root`] says) — the walk only ever echoes it back to the sink,
/// never interprets it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dir {
    pub path: String,
    pub key: u64,
    pub depth: u32,
}

/// One subdirectory the sink wants descended into, with the id it has already
/// allocated for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Child {
    pub name: String,
    pub key: u64,
}

/// The sink refused what the walk gave it. Carries a message rather than a
/// structured reason because the only thing a caller can do with it is show or
/// log it — the same shape as `crate::protocol::ProtocolError`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SinkError(pub String);

impl std::fmt::Display for SinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for SinkError {}

/// Where a walk's results go. Implemented on the app side by
/// `elevation::graft::ScanGraft`; a recording fake in this module's own tests
/// stands in for it here.
///
/// Every method that can fail returns [`SinkError`] rather than panicking:
/// a scan invariant this sink cannot honour (for example, the "no permanent
/// delete as a silent fallback" rule) must stop the walk, not be swallowed.
pub trait EntrySink {
    /// The directory the walk starts from, and the id already allocated for
    /// it. Read once, at the start of [`walk`].
    fn root(&self) -> Dir;

    /// One directory's children arrived. Returns the subset that are
    /// directories the walk should descend into, each carrying the id the
    /// sink has already allocated for it — allocation stays entirely on the
    /// app side; queueing stays entirely here.
    fn entries(
        &mut self,
        dir: &Dir,
        entries: Vec<DirEntry>,
        truncated: bool,
    ) -> Result<Vec<Child>, SinkError>;

    /// The helper refused to enumerate `dir` (access denied, vanished, ...).
    /// The walk continues with whatever else is queued.
    fn refused(&mut self, dir: &Dir, code: RefusalCode, message: &str) -> Result<(), SinkError>;

    /// `dir` was discovered but never requested — the walk's own depth or
    /// request budget was exhausted, or the session ended before it could be
    /// reached. Scan errors are preserved, never silently skipped, so every
    /// directory the walk gives up on reaches this method exactly once.
    fn not_read(&mut self, dir: &Dir, reason: &str) -> Result<(), SinkError>;
}

/// Ceilings the walk will not cross, independent of what the sink or the
/// helper would otherwise allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkLimits {
    /// Directories the walk will issue an `EnumerateDir` request for. Chosen
    /// to match [`MAX_REQUESTS_PER_SESSION`]: past that many requests the
    /// helper ends the session on its own account, so refusing to enqueue
    /// beyond it costs nothing extra and turns a hard session death into a
    /// reported, per-directory `not_read`.
    pub max_requests: u64,
    /// Depth (root = 0) beyond which a directory is reported `not_read`
    /// rather than requested, mirroring
    /// `crate::protocol` callers' own `max_depth` on the unelevated walker.
    pub max_depth: u32,
}

impl WalkLimits {
    pub fn new(max_requests: u64, max_depth: u32) -> Self {
        Self {
            max_requests,
            max_depth,
        }
    }
}

impl Default for WalkLimits {
    fn default() -> Self {
        Self {
            max_requests: MAX_REQUESTS_PER_SESSION,
            // Mirrors `WindowsScanConfig::default().max_depth` in
            // `scan/windows/enumerate.rs`, so an elevated re-read is bounded
            // the same way the scan that requested it was.
            max_depth: 2_048,
        }
    }
}

/// Final tallies for one walk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WalkOutcome {
    pub entries_seen: u64,
    pub dirs_requested: u64,
    pub refusals: u64,
    pub truncated_dirs: u64,
}

/// Join a child name onto a display path exactly as
/// `scan/windows/path.rs::join_display` does: `C:\` + `Windows` ->
/// `C:\Windows`, `\\srv\share` + `x` -> `\\srv\share\x`.
///
/// Kept in step with that function by
/// `elevation::graft`'s drift-guard test, which hands the same table to both:
/// they are separately compiled artefacts and this is the one place their
/// agreement can be proven.
pub fn join_child(parent: &str, name: &str) -> String {
    if parent.ends_with('\\') {
        format!("{parent}{name}")
    } else {
        format!("{parent}\\{name}")
    }
}

/// Report every directory in `queue`, plus `dir` itself, as `not_read` for
/// `reason` — used when the walk is ending for a reason that has nothing to
/// do with any one directory (cancellation, a dead transport) rather than one
/// that condemns a single directory on its own (depth, budget). `dir` is
/// included because it was popped off the queue but never resolved to
/// entries, a refusal, or its own `not_read`: leaving it out would still
/// orphan exactly the row the caller is trying to avoid orphaning.
///
/// Sink errors are swallowed here rather than propagated: the walk is already
/// returning the error that caused the drain, and one sink failure must not
/// stop the rest of the queue from being reported.
fn drain_unread(sink: &mut dyn EntrySink, dir: Dir, queue: VecDeque<Dir>, reason: &str) {
    let _ = sink.not_read(&dir, reason);
    for leftover in queue {
        let _ = sink.not_read(&leftover, reason);
    }
}

/// Breadth-first drive of one elevated enumeration: request the root, hand its
/// answer to `sink`, queue whatever it says to descend into, repeat.
///
/// Bounded in two independent ways (`limits`) and stoppable at any point
/// between requests (`Transport::cancelled`). Every directory the walk does
/// not end up requesting — because it was too deep, because the budget ran
/// out, or because the session ended early (cancellation, a fatal transport
/// error, or a protocol violation) — is reported to the sink via
/// [`EntrySink::not_read`] before this returns; nothing is silently dropped,
/// except when the sink itself is the thing that failed, in which case there
/// is no queue left worth draining into it.
pub fn walk<T: Transport>(
    conversation: &mut Conversation<T>,
    sink: &mut dyn EntrySink,
    limits: WalkLimits,
) -> Result<WalkOutcome, ClientError> {
    let mut outcome = WalkOutcome::default();
    let mut queue: VecDeque<Dir> = VecDeque::from([sink.root()]);

    while let Some(dir) = queue.pop_front() {
        if conversation.is_cancelled() {
            drain_unread(sink, dir, queue, "the elevated session was cancelled");
            return Err(ClientError::Cancelled);
        }
        if dir.depth > limits.max_depth {
            sink.not_read(&dir, "the elevated walk's depth limit was reached")
                .map_err(|e| ClientError::Sink(e.0))?;
            continue;
        }

        outcome.dirs_requested += 1;
        let result = match conversation.request(Op::EnumerateDir {
            path: dir.path.clone(),
        }) {
            Ok(result) => result,
            Err(err) => {
                drain_unread(
                    sink,
                    dir,
                    queue,
                    "the elevated session ended before this directory could be read",
                );
                return Err(err);
            }
        };
        match result {
            OpResult::Entries { entries, truncated } => {
                outcome.entries_seen += entries.len() as u64;
                if truncated {
                    outcome.truncated_dirs += 1;
                }
                let children = sink
                    .entries(&dir, entries, truncated)
                    .map_err(|e| ClientError::Sink(e.0))?;
                for child in children {
                    let child_dir = Dir {
                        path: join_child(&dir.path, &child.name),
                        key: child.key,
                        depth: dir.depth + 1,
                    };
                    // Past the budget, a newly discovered directory is
                    // reported and forgotten rather than queued — queueing it
                    // only to report it later at shutdown would cost memory
                    // for no benefit, since the helper ends the session at
                    // this same ceiling regardless.
                    if outcome.dirs_requested + queue.len() as u64 >= limits.max_requests {
                        sink.not_read(
                            &child_dir,
                            "the elevated session's request budget was exhausted",
                        )
                        .map_err(|e| ClientError::Sink(e.0))?;
                    } else {
                        queue.push_back(child_dir);
                    }
                }
            }
            OpResult::Refused { code, message } => {
                outcome.refusals += 1;
                sink.refused(&dir, code, &message)
                    .map_err(|e| ClientError::Sink(e.0))?;
            }
            // `Done` answers a write verb; a client that only ever sends
            // `EnumerateDir` never expects it. That makes this a protocol
            // violation rather than anything `dir` itself did, so it is
            // drained the same way a cancellation or a transport failure
            // is — the helper is not going to answer any better for the
            // rest of the queue either.
            OpResult::Done => {
                drain_unread(
                    sink,
                    dir,
                    queue,
                    "the helper answered a request this walk never sent",
                );
                return Err(ClientError::UnexpectedFrame(FrameKind::Response));
            }
        }
    }
    Ok(outcome)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::exec::Executor;
    use crate::fs::FakeFs;
    use crate::protocol::{OpClass, Progress};
    use crate::state::{Disposition, Session};
    use std::collections::{HashMap, HashSet, VecDeque as Deque};
    use std::sync::{Arc, Mutex};

    // -- an in-memory transport: bytes written are decoded as one frame,
    //    bytes queued are handed back on read -------------------------------

    #[derive(Default)]
    struct FakeTransport {
        /// Every frame written by the code under test, concatenated in order.
        sent: Vec<u8>,
        /// Bytes waiting to be read, queued by the test in advance.
        inbox: Deque<u8>,
        cancelled: bool,
        closed: bool,
    }

    impl Transport for FakeTransport {
        fn write_all(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
            // A peer that has gone away fails the write, exactly as
            // `PipeTransport::write_all` does when `WriteFile` reports the
            // handle closed. Bytes it queued before leaving stay readable.
            if self.closed {
                return Err(ClientError::Closed);
            }
            self.sent.extend_from_slice(bytes);
            Ok(())
        }

        fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, ClientError> {
            if self.inbox.is_empty() {
                if self.closed {
                    return Ok(0);
                }
                return Err(ClientError::Io("no more bytes queued in the fake".into()));
            }
            let mut n = 0;
            while n < buf.len() {
                let Some(byte) = self.inbox.pop_front() else {
                    break;
                };
                buf[n] = byte;
                n += 1;
            }
            Ok(n)
        }

        fn cancelled(&self) -> bool {
            self.cancelled
        }
    }

    impl FakeTransport {
        fn queue_frame(&mut self, kind: FrameKind, value: &impl serde::Serialize) {
            let bytes = Frame::encode(kind, value).unwrap();
            self.inbox.extend(bytes);
        }

        fn sent_frames(&self) -> Vec<Frame> {
            let mut decoder = FrameDecoder::new();
            decoder.push(&self.sent);
            let mut frames = Vec::new();
            while let Some(frame) = decoder.next_frame().unwrap() {
                frames.push(frame);
            }
            frames
        }
    }

    fn entries_response(id: u64) -> Response {
        Response {
            id,
            result: OpResult::Entries {
                entries: vec![],
                truncated: false,
            },
        }
    }

    // -- Conversation ---------------------------------------------------------

    #[test]
    fn a_conversation_sends_hello_then_one_request() {
        let mut transport = FakeTransport::default();
        transport.queue_frame(FrameKind::Response, &entries_response(1));
        let mut conversation = Conversation::new(transport);
        conversation.hello().unwrap();
        conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap();

        let sent = conversation.transport().sent_frames();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].kind, FrameKind::Hello);
        assert_eq!(
            sent[0].decode::<Hello>().unwrap().protocol,
            PROTOCOL_VERSION
        );
        assert_eq!(sent[1].kind, FrameKind::Request);
        assert_eq!(sent[1].decode::<Request>().unwrap().id, 1);
    }

    #[test]
    fn request_ids_increase_and_a_response_is_routed_by_id() {
        let mut transport = FakeTransport::default();
        transport.queue_frame(FrameKind::Response, &entries_response(1));
        transport.queue_frame(FrameKind::Response, &entries_response(2));
        let mut conversation = Conversation::new(transport);
        conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap();
        conversation
            .request(Op::EnumerateDir {
                path: "C:\\b".into(),
            })
            .unwrap();
        let sent = conversation.transport().sent_frames();
        assert_eq!(sent[0].decode::<Request>().unwrap().id, 1);
        assert_eq!(sent[1].decode::<Request>().unwrap().id, 2);
    }

    /// A response naming a request this side never sent is a protocol error,
    /// not something to shrug off.
    #[test]
    fn a_response_for_the_wrong_id_is_a_protocol_error() {
        let mut transport = FakeTransport::default();
        transport.queue_frame(FrameKind::Response, &entries_response(99));
        let mut conversation = Conversation::new(transport);
        let err = conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap_err();
        assert!(matches!(err, ClientError::Protocol(_)), "{err:?}");
    }

    /// A `Progress` frame is advisory and dropped, not returned to the caller.
    #[test]
    fn progress_frames_are_read_and_discarded() {
        let mut transport = FakeTransport::default();
        transport.queue_frame(
            FrameKind::Progress,
            &Progress {
                id: 1,
                done: 1,
                total: None,
            },
        );
        transport.queue_frame(FrameKind::Response, &entries_response(1));
        let mut conversation = Conversation::new(transport);
        let result = conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap();
        assert!(matches!(result, OpResult::Entries { .. }));
    }

    #[test]
    fn an_error_frame_naming_a_version_becomes_protocol_mismatch() {
        let mut transport = FakeTransport::default();
        transport.queue_frame(
            FrameKind::Error,
            &ErrorFrame {
                code: ErrorCode::ProtocolMismatch,
                message: "peer speaks a different protocol version".into(),
                expected_protocol: Some(7),
            },
        );
        let mut conversation = Conversation::new(transport);
        let err = conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap_err();
        assert_eq!(
            err,
            ClientError::ProtocolMismatch {
                app: PROTOCOL_VERSION,
                helper: 7
            }
        );
    }

    #[test]
    fn other_error_frames_become_a_generic_helper_error() {
        let mut transport = FakeTransport::default();
        transport.queue_frame(
            FrameKind::Error,
            &ErrorFrame {
                code: ErrorCode::IdleTimeout,
                message: "no request for a while".into(),
                expected_protocol: None,
            },
        );
        let mut conversation = Conversation::new(transport);
        let err = conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap_err();
        assert_eq!(
            err,
            ClientError::Helper {
                code: ErrorCode::IdleTimeout,
                message: "no request for a while".into()
            }
        );
    }

    /// The helper's own vocabulary (`Hello`, `Request`, `Cancel`) must never be
    /// accepted from the other side of the wire.
    #[test]
    fn a_frame_only_the_app_may_send_is_rejected_if_it_arrives_from_the_helper() {
        let mut transport = FakeTransport::default();
        transport.queue_frame(
            FrameKind::Request,
            &Request {
                id: 1,
                op: Op::EnumerateDir { path: "x".into() },
            },
        );
        let mut conversation = Conversation::new(transport);
        let err = conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap_err();
        assert_eq!(err, ClientError::UnexpectedFrame(FrameKind::Request));
    }

    #[test]
    fn the_peer_closing_before_answering_is_reported_as_closed() {
        let transport = FakeTransport {
            closed: true,
            ..Default::default()
        };
        let mut conversation = Conversation::new(transport);
        let err = conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap_err();
        assert_eq!(err, ClientError::Closed);
    }

    /// A helper that refuses the session — a protocol mismatch, an idle
    /// timeout — writes its `ErrorFrame` and then exits. By then this side is
    /// already writing its next frame, so the failed write is what it notices
    /// first. The reason the helper actually stated has to survive that:
    /// reporting `Closed` would throw away the only explanation there is.
    #[test]
    fn a_reason_stated_before_the_peer_closed_survives_the_failed_write() {
        let mut transport = FakeTransport {
            closed: true,
            ..Default::default()
        };
        transport.queue_frame(
            FrameKind::Error,
            &ErrorFrame {
                code: ErrorCode::ProtocolMismatch,
                message: "peer speaks a different protocol version".into(),
                expected_protocol: Some(PROTOCOL_VERSION),
            },
        );
        let mut conversation = Conversation::with_protocol(transport, PROTOCOL_VERSION + 1);
        let err = conversation
            .request(Op::EnumerateDir {
                path: "C:\\a".into(),
            })
            .unwrap_err();
        assert_eq!(
            err,
            ClientError::ProtocolMismatch {
                app: PROTOCOL_VERSION + 1,
                helper: PROTOCOL_VERSION,
            }
        );
    }

    #[test]
    fn with_protocol_lets_a_test_announce_a_different_version_than_this_build() {
        let transport = FakeTransport::default();
        let mut conversation = Conversation::with_protocol(transport, PROTOCOL_VERSION + 5);
        conversation.hello().unwrap();
        let sent = conversation.transport().sent_frames();
        assert_eq!(
            sent[0].decode::<Hello>().unwrap().protocol,
            PROTOCOL_VERSION + 5
        );
    }

    // -- join_child -----------------------------------------------------------

    #[test]
    fn join_child_matches_the_scan_walkers_join_display_table() {
        for (parent, name, expected) in [
            ("C:\\", "Windows", "C:\\Windows"),
            ("C:\\Windows", "System32", "C:\\Windows\\System32"),
            ("\\\\srv\\share", "x", "\\\\srv\\share\\x"),
            ("\\\\srv\\share\\", "x", "\\\\srv\\share\\x"),
        ] {
            assert_eq!(join_child(parent, name), expected, "{parent} + {name}");
        }
    }

    // -- walk: a recording sink over a scripted transport ----------------------

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum SinkEvent {
        Entries {
            path: String,
            names: Vec<String>,
            truncated: bool,
        },
        Refused {
            path: String,
            code: RefusalCode,
        },
        NotRead {
            path: String,
        },
    }

    struct RecordingSink {
        root: Dir,
        next_key: u64,
        events: Arc<Mutex<Vec<SinkEvent>>>,
        fail_on: Option<String>,
    }

    impl RecordingSink {
        fn new(root_path: &str) -> Self {
            Self {
                root: Dir {
                    path: root_path.into(),
                    key: 1,
                    depth: 0,
                },
                next_key: 2,
                events: Arc::new(Mutex::new(Vec::new())),
                fail_on: None,
            }
        }

        fn failing_on(mut self, path: &str) -> Self {
            self.fail_on = Some(path.to_string());
            self
        }

        fn events(&self) -> Vec<SinkEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    impl EntrySink for RecordingSink {
        fn root(&self) -> Dir {
            self.root.clone()
        }

        fn entries(
            &mut self,
            dir: &Dir,
            entries: Vec<DirEntry>,
            truncated: bool,
        ) -> Result<Vec<Child>, SinkError> {
            if self.fail_on.as_deref() == Some(dir.path.as_str()) {
                return Err(SinkError("the sink refused this batch".into()));
            }
            self.events.lock().unwrap().push(SinkEvent::Entries {
                path: dir.path.clone(),
                names: entries.iter().map(|e| e.name.clone()).collect(),
                truncated,
            });
            let mut children = Vec::new();
            for entry in &entries {
                if entry.is_dir {
                    children.push(Child {
                        name: entry.name.clone(),
                        key: self.next_key,
                    });
                    self.next_key += 1;
                }
            }
            Ok(children)
        }

        fn refused(
            &mut self,
            dir: &Dir,
            code: RefusalCode,
            _message: &str,
        ) -> Result<(), SinkError> {
            self.events.lock().unwrap().push(SinkEvent::Refused {
                path: dir.path.clone(),
                code,
            });
            Ok(())
        }

        fn not_read(&mut self, dir: &Dir, _reason: &str) -> Result<(), SinkError> {
            self.events.lock().unwrap().push(SinkEvent::NotRead {
                path: dir.path.clone(),
            });
            Ok(())
        }
    }

    fn dir_entry(name: &str, is_dir: bool) -> DirEntry {
        DirEntry {
            name: name.into(),
            is_dir,
            is_reparse: false,
            size: if is_dir { 0 } else { 42 },
            modified_ms: None,
        }
    }

    /// A transport that answers `EnumerateDir` requests from a fixed
    /// directory-name tree, entirely in memory: no pipe, no `Executor`. Good
    /// enough to drive `walk()`'s own logic; the both-halves test below is
    /// what proves the client speaks the protocol the real server implements.
    #[derive(Default)]
    struct ScriptedTransport {
        tree: HashMap<String, Vec<DirEntry>>,
        truncate: HashSet<String>,
        refuse: HashMap<String, RefusalCode>,
        done: HashSet<String>,
        pending: Deque<u8>,
        cancel_after_requests: Option<u32>,
        /// Counted on the *read* side: a response the walk has fully
        /// received, not merely a request that was sent. Cancellation must
        /// take effect between requests, never in the middle of collecting
        /// the one already in flight.
        responses_delivered: u32,
        /// Requests sent so far, counted on the *write* side — used only by
        /// `failing_after` to fail a later request while letting earlier ones
        /// through, standing in for a pipe that dies mid-conversation.
        requests_sent: u32,
        fail_after_requests: Option<u32>,
    }

    impl ScriptedTransport {
        fn dir(mut self, path: &str, entries: Vec<DirEntry>) -> Self {
            self.tree.insert(path.into(), entries);
            self
        }

        fn truncated(mut self, path: &str) -> Self {
            self.truncate.insert(path.into());
            self
        }

        fn refusing(mut self, path: &str, code: RefusalCode) -> Self {
            self.refuse.insert(path.into(), code);
            self
        }

        /// Answer a request for `path` with `OpResult::Done` — the response
        /// shape a write verb gets, never `EnumerateDir` — standing in for a
        /// helper that violates the protocol.
        fn answering_done(mut self, path: &str) -> Self {
            self.done.insert(path.into());
            self
        }

        fn cancelling_after(mut self, requests: u32) -> Self {
            self.cancel_after_requests = Some(requests);
            self
        }

        /// Let the first `requests` requests through, then fail every
        /// request after that at the transport level (before a response is
        /// even queued) rather than delivering an answer for it.
        fn failing_after(mut self, requests: u32) -> Self {
            self.fail_after_requests = Some(requests);
            self
        }
    }

    impl Transport for ScriptedTransport {
        fn write_all(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
            let mut decoder = FrameDecoder::new();
            decoder.push(bytes);
            if let Ok(Some(frame)) = decoder.next_frame() {
                if frame.kind == FrameKind::Request {
                    self.requests_sent += 1;
                    if self
                        .fail_after_requests
                        .is_some_and(|n| self.requests_sent > n)
                    {
                        return Err(ClientError::Io(
                            "the scripted transport was told to fail here".into(),
                        ));
                    }
                    let request: Request = frame.decode().unwrap();
                    // `Op` has exactly one variant in a default build and five
                    // under `--features elevated-writes`. A plain binding stops
                    // compiling in the second case; a `let ... else` is an
                    // unreachable-else lint in the first. A match whose
                    // catch-all carries the same cfg as the verbs it covers is
                    // the one form that compiles in both, which is what the
                    // Windows job builds.
                    let path = match &request.op {
                        Op::EnumerateDir { path } => path,
                        #[cfg(feature = "elevated-writes")]
                        other => panic!("the client only ever sends EnumerateDir, got {other:?}"),
                    };
                    let result = if self.done.contains(path) {
                        OpResult::Done
                    } else if let Some(code) = self.refuse.get(path) {
                        OpResult::Refused {
                            code: *code,
                            message: "refused by the script".into(),
                        }
                    } else {
                        OpResult::Entries {
                            entries: self.tree.get(path).cloned().unwrap_or_default(),
                            truncated: self.truncate.contains(path),
                        }
                    };
                    let response = Response {
                        id: request.id,
                        result,
                    };
                    self.pending
                        .extend(Frame::encode(FrameKind::Response, &response).unwrap());
                }
            }
            Ok(())
        }

        fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, ClientError> {
            if self.pending.is_empty() {
                return Err(ClientError::Io(
                    "the scripted transport has nothing queued".into(),
                ));
            }
            let mut n = 0;
            while n < buf.len() {
                let Some(byte) = self.pending.pop_front() else {
                    break;
                };
                buf[n] = byte;
                n += 1;
            }
            if self.pending.is_empty() {
                self.responses_delivered += 1;
            }
            Ok(n)
        }

        fn cancelled(&self) -> bool {
            self.cancel_after_requests
                .is_some_and(|n| self.responses_delivered >= n)
        }
    }

    #[test]
    fn the_walk_is_breadth_first_and_descends_only_what_the_sink_returns() {
        let transport = ScriptedTransport::default()
            .dir(
                "C:\\root",
                vec![dir_entry("a", true), dir_entry("f.txt", false)],
            )
            .dir("C:\\root\\a", vec![dir_entry("nested.txt", false)]);
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root");
        let outcome = walk(&mut conversation, &mut sink, WalkLimits::default()).unwrap();

        assert_eq!(outcome.dirs_requested, 2);
        assert_eq!(outcome.entries_seen, 3);
        assert_eq!(outcome.refusals, 0);
        assert_eq!(
            sink.events(),
            vec![
                SinkEvent::Entries {
                    path: "C:\\root".into(),
                    names: vec!["a".into(), "f.txt".into()],
                    truncated: false,
                },
                SinkEvent::Entries {
                    path: "C:\\root\\a".into(),
                    names: vec!["nested.txt".into()],
                    truncated: false,
                },
            ],
            "breadth-first: the root's own children are recorded before its subdirectory's"
        );
    }

    #[test]
    fn a_refusal_is_reported_and_the_walk_continues() {
        let transport = ScriptedTransport::default()
            .dir(
                "C:\\root",
                vec![dir_entry("locked", true), dir_entry("ok", true)],
            )
            .refusing("C:\\root\\locked", RefusalCode::AccessDenied)
            .dir("C:\\root\\ok", vec![]);
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root");
        let outcome = walk(&mut conversation, &mut sink, WalkLimits::default()).unwrap();

        assert_eq!(outcome.refusals, 1);
        assert!(sink.events().contains(&SinkEvent::Refused {
            path: "C:\\root\\locked".into(),
            code: RefusalCode::AccessDenied,
        }));
        assert!(sink.events().iter().any(|e| matches!(
            e,
            SinkEvent::Entries { path, .. } if path == "C:\\root\\ok"
        )));
    }

    #[test]
    fn a_protocol_violation_drains_the_rest_of_the_queue_as_not_read() {
        let transport = ScriptedTransport::default()
            .dir("C:\\root", vec![dir_entry("a", true), dir_entry("b", true)])
            .answering_done("C:\\root\\a");
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root");
        let err = walk(&mut conversation, &mut sink, WalkLimits::default()).unwrap_err();

        assert_eq!(err, ClientError::UnexpectedFrame(FrameKind::Response));
        // "a" itself was popped off the queue but never resolved, and "b"
        // never even got a request: both must reach the sink rather than be
        // silently dropped when the helper answers a verb this walk never
        // sent.
        assert!(sink.events().contains(&SinkEvent::NotRead {
            path: "C:\\root\\a".into(),
        }));
        assert!(sink.events().contains(&SinkEvent::NotRead {
            path: "C:\\root\\b".into(),
        }));
    }

    #[test]
    fn a_truncated_listing_reaches_the_sink_with_its_flag() {
        let transport = ScriptedTransport::default()
            .dir("C:\\root", vec![dir_entry("a", false)])
            .truncated("C:\\root");
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root");
        let outcome = walk(&mut conversation, &mut sink, WalkLimits::default()).unwrap();
        assert_eq!(outcome.truncated_dirs, 1);
        assert_eq!(
            sink.events(),
            vec![SinkEvent::Entries {
                path: "C:\\root".into(),
                names: vec!["a".into()],
                truncated: true,
            }]
        );
    }

    #[test]
    fn the_pending_budget_reports_every_folder_it_could_not_read() {
        let transport = ScriptedTransport::default().dir(
            "C:\\root",
            vec![
                dir_entry("a", true),
                dir_entry("b", true),
                dir_entry("c", true),
            ],
        );
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root");
        // Budget of 2: the root itself, plus room for exactly one child.
        let outcome = walk(&mut conversation, &mut sink, WalkLimits::new(2, 64)).unwrap();
        assert_eq!(
            outcome.dirs_requested, 2,
            "the root, plus the one child the budget had room for"
        );
        let not_read: Vec<_> = sink
            .events()
            .into_iter()
            .filter(|e| matches!(e, SinkEvent::NotRead { .. }))
            .collect();
        assert_eq!(
            not_read.len(),
            2,
            "both children past the budget are reported, not just the first"
        );
    }

    #[test]
    fn a_depth_beyond_the_limit_is_reported_and_never_requested() {
        let transport = ScriptedTransport::default().dir("C:\\root", vec![dir_entry("a", true)]);
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root");
        let outcome = walk(&mut conversation, &mut sink, WalkLimits::new(100, 0)).unwrap();
        assert_eq!(outcome.dirs_requested, 1, "only the root, at depth 0");
        assert_eq!(
            sink.events(),
            vec![
                SinkEvent::Entries {
                    path: "C:\\root".into(),
                    names: vec!["a".into()],
                    truncated: false,
                },
                SinkEvent::NotRead {
                    path: "C:\\root\\a".into(),
                },
            ]
        );
    }

    #[test]
    fn a_sink_error_stops_the_walk() {
        let transport = ScriptedTransport::default().dir("C:\\root", vec![dir_entry("a", true)]);
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root").failing_on("C:\\root");
        let err = walk(&mut conversation, &mut sink, WalkLimits::default()).unwrap_err();
        assert!(matches!(err, ClientError::Sink(_)), "{err:?}");
    }

    #[test]
    fn a_cancelled_transport_stops_between_requests() {
        let transport = ScriptedTransport::default()
            .dir("C:\\root", vec![dir_entry("a", true), dir_entry("b", true)])
            .dir("C:\\root\\a", vec![])
            .dir("C:\\root\\b", vec![])
            .cancelling_after(1);
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root");
        let err = walk(&mut conversation, &mut sink, WalkLimits::default()).unwrap_err();
        assert_eq!(err, ClientError::Cancelled);
        // The root was requested (that is what set `cancel_after`); nothing
        // past it ever was — but both of the queued children it discovered
        // are still reported `not_read` rather than left as silent orphans.
        assert_eq!(
            sink.events(),
            vec![
                SinkEvent::Entries {
                    path: "C:\\root".into(),
                    names: vec!["a".into(), "b".into()],
                    truncated: false,
                },
                SinkEvent::NotRead {
                    path: "C:\\root\\a".into(),
                },
                SinkEvent::NotRead {
                    path: "C:\\root\\b".into(),
                },
            ]
        );
    }

    #[test]
    fn a_fatal_transport_error_drains_the_current_and_queued_directories() {
        // The root's request goes through; the request for "a" fails at the
        // transport level before any response is queued for it — standing in
        // for a pipe that dies mid-conversation.
        let transport = ScriptedTransport::default()
            .dir("C:\\root", vec![dir_entry("a", true), dir_entry("b", true)])
            .failing_after(1);
        let mut conversation = Conversation::new(transport);
        let mut sink = RecordingSink::new("C:\\root");
        let err = walk(&mut conversation, &mut sink, WalkLimits::default()).unwrap_err();
        assert!(matches!(err, ClientError::Io(_)), "{err:?}");
        // The directory whose request failed ("a") and the one still queued
        // behind it ("b") are both reported, not silently dropped.
        assert_eq!(
            sink.events(),
            vec![
                SinkEvent::Entries {
                    path: "C:\\root".into(),
                    names: vec!["a".into(), "b".into()],
                    truncated: false,
                },
                SinkEvent::NotRead {
                    path: "C:\\root\\a".into(),
                },
                SinkEvent::NotRead {
                    path: "C:\\root\\b".into(),
                },
            ]
        );
    }

    // -- the both-halves test: the real server answering the real client -----

    const ROOT_CANON: &str = r"\\?\Volume{1}\Users\bob";

    fn real_server_tree() -> FakeFs {
        FakeFs::new()
            .dir(r"C:\Users\bob", ROOT_CANON)
            .with_entries(
                r"C:\Users\bob",
                vec![dir_entry("docs", true), dir_entry("a.txt", false)],
            )
            .dir(r"C:\Users\bob\docs", r"\\?\Volume{1}\Users\bob\docs")
            .with_children(r"C:\Users\bob\docs", &["report.txt"])
    }

    /// The real protocol state machine and dispatcher, driven synchronously by
    /// whatever the client writes — no pipe, no thread, but the exact same
    /// [`Session`]/[`Executor`] the Windows server (`crate::pipe::Server`)
    /// runs. This is the macOS proof that [`Conversation`] and [`walk`] speak
    /// the protocol `crate::pipe` actually implements, not a paraphrase of it.
    struct RealServerTransport {
        session: Session,
        executor: Executor<FakeFs>,
        pending: Deque<u8>,
        ended: bool,
    }

    impl RealServerTransport {
        fn new(executor: Executor<FakeFs>) -> Self {
            Self {
                session: Session::new(executor.op_class()),
                executor,
                pending: Deque::new(),
                ended: false,
            }
        }

        fn push<V: serde::Serialize>(&mut self, kind: FrameKind, value: &V) {
            self.pending.extend(Frame::encode(kind, value).unwrap());
        }
    }

    impl Transport for RealServerTransport {
        fn write_all(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
            if self.ended {
                return Ok(());
            }
            let mut decoder = FrameDecoder::new();
            decoder.push(bytes);
            while let Ok(Some(frame)) = decoder.next_frame() {
                match frame.kind {
                    FrameKind::Hello => {
                        let hello: Hello = frame.decode().unwrap();
                        if let Err(violation) = self.session.on_hello(&hello) {
                            // Mirrors `crate::pipe::Server::fail` exactly: only
                            // a protocol mismatch carries the helper's version.
                            self.push(
                                FrameKind::Error,
                                &ErrorFrame {
                                    code: violation.code,
                                    message: violation.reason.into(),
                                    expected_protocol: matches!(
                                        violation.code,
                                        ErrorCode::ProtocolMismatch
                                    )
                                    .then_some(PROTOCOL_VERSION),
                                },
                            );
                            self.ended = true;
                        }
                    }
                    FrameKind::Request => {
                        let request: Request = frame.decode().unwrap();
                        match self.session.on_request(&request) {
                            Ok(Disposition::Run) => {
                                let result = self.executor.run(&request.op);
                                self.session.on_completed(request.id).unwrap();
                                self.push(
                                    FrameKind::Response,
                                    &Response {
                                        id: request.id,
                                        result,
                                    },
                                );
                            }
                            Ok(Disposition::Refuse(code, message)) => {
                                self.session.on_completed(request.id).unwrap();
                                self.push(
                                    FrameKind::Response,
                                    &Response {
                                        id: request.id,
                                        result: OpResult::Refused {
                                            code,
                                            message: message.into(),
                                        },
                                    },
                                );
                            }
                            Err(violation) => {
                                self.push(
                                    FrameKind::Error,
                                    &ErrorFrame {
                                        code: violation.code,
                                        message: violation.reason.into(),
                                        expected_protocol: None,
                                    },
                                );
                                self.ended = true;
                            }
                        }
                    }
                    FrameKind::Cancel => {
                        let cancel: Cancel = frame.decode().unwrap();
                        let _ = self.session.on_cancel(cancel.id);
                    }
                    FrameKind::Response | FrameKind::Progress | FrameKind::Error => {
                        self.ended = true;
                    }
                }
            }
            Ok(())
        }

        fn read_some(&mut self, buf: &mut [u8]) -> Result<usize, ClientError> {
            if self.pending.is_empty() {
                if self.ended {
                    return Ok(0);
                }
                return Err(ClientError::Io(
                    "the fake server produced nothing yet".into(),
                ));
            }
            let mut n = 0;
            while n < buf.len() {
                let Some(byte) = self.pending.pop_front() else {
                    break;
                };
                buf[n] = byte;
                n += 1;
            }
            Ok(n)
        }

        fn cancelled(&self) -> bool {
            false
        }
    }

    #[test]
    fn the_real_server_halves_answer_the_real_client() {
        let executor = Executor::pin(real_server_tree(), r"C:\Users\bob", OpClass::Enumerate)
            .expect("the root must pin");
        let transport = RealServerTransport::new(executor);
        let mut conversation = Conversation::new(transport);
        conversation
            .hello()
            .expect("the real server accepts our hello");

        let mut sink = RecordingSink::new(r"C:\Users\bob");
        let outcome = walk(&mut conversation, &mut sink, WalkLimits::default())
            .expect("a real Session/Executor pair must answer the real client");

        assert_eq!(outcome.dirs_requested, 2);
        assert_eq!(outcome.entries_seen, 3);
        assert_eq!(
            sink.events(),
            vec![
                SinkEvent::Entries {
                    path: r"C:\Users\bob".into(),
                    names: vec!["docs".into(), "a.txt".into()],
                    truncated: false,
                },
                SinkEvent::Entries {
                    path: r"C:\Users\bob\docs".into(),
                    names: vec!["report.txt".into()],
                    truncated: false,
                },
            ]
        );
    }

    /// The other half of the both-halves proof: a real protocol mismatch,
    /// produced by the real `Session::on_hello`, reaches the real client as
    /// `ClientError::ProtocolMismatch`.
    #[test]
    fn the_real_server_reports_a_real_protocol_mismatch() {
        let executor = Executor::pin(real_server_tree(), r"C:\Users\bob", OpClass::Enumerate)
            .expect("the root must pin");
        let transport = RealServerTransport::new(executor);
        let mut conversation = Conversation::with_protocol(transport, PROTOCOL_VERSION + 1);
        conversation.hello().unwrap();
        let err = conversation
            .request(Op::EnumerateDir {
                path: r"C:\Users\bob".into(),
            })
            .unwrap_err();
        assert_eq!(
            err,
            ClientError::ProtocolMismatch {
                app: PROTOCOL_VERSION + 1,
                helper: PROTOCOL_VERSION,
            },
            "the real Session reports its own PROTOCOL_VERSION, not the app's expectation"
        );
    }
}
