//! The wire contract between the non-elevated app and the elevated helper
//! (ARCHITECTURE.md §11, ADR-015 decision 10).
//!
//! Two rules shape everything here.
//!
//! **Reject, do not negotiate.** The version must equal [`PROTOCOL_VERSION`]
//! exactly. There is no range, no "highest common version" and no capability
//! bitmap, because negotiation is downgrade surface and the two binaries ship
//! as one unit. An unknown field, an unknown operation tag, an unknown frame
//! type and an oversized frame are all errors, never ignored values.
//!
//! **The schema is the allowlist.** There is no field anywhere below that could
//! carry a command line, a DLL path, a key, a token or a provider setting, and
//! no verb that takes one. SECURITY_AND_PRIVACY.md §2's "do not expose a
//! generic privileged shell" is therefore a property of these types rather than
//! a rule someone has to remember.

use serde::{Deserialize, Serialize};

/// Bumped whenever any type in this module changes shape. Both ends compare
/// against this one constant and refuse anything else (ADR-015 decision 10).
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum payload of a single frame. Checked against the length prefix
/// *before* anything is allocated.
pub const MAX_FRAME_BYTES: usize = 64 * 1024;

/// Upper bound on a path the helper will even look at. Win32 permits 32,767
/// wide characters; nothing this app does needs a tenth of that, and an
/// unbounded path is an easy way to make validation expensive.
pub const MAX_PATH_CHARS: usize = 4096;

/// A helper is launched for one task. This is a backstop against a caller that
/// never closes the pipe, not a capacity target.
pub const MAX_REQUESTS_PER_SESSION: u64 = 10_000;

/// Entries returned by one `EnumerateDir` call. Directories with more children
/// are reported as truncated rather than split across frames, which keeps the
/// "one request, one response" rule in [`crate::state`] intact.
pub const MAX_ENTRIES_PER_RESPONSE: usize = 1_024;

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

/// Wire framing is `u32 length (LE) || u8 kind || payload`, where `length`
/// counts the payload only.
///
/// The length prefix is not redundant with `PIPE_TYPE_MESSAGE`: the kernel's
/// message boundaries are a mode flag on a handle, and framing correctness must
/// not depend on one being set. Newline-delimited JSON was rejected because it
/// forces a scan of attacker-influenced bytes for a delimiter and turns the
/// size bound into a post-hoc check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[repr(u8)]
pub enum FrameKind {
    /// App → helper, first frame on the pipe. Carries the protocol version.
    Hello = 1,
    /// App → helper. One [`Request`].
    Request = 2,
    /// App → helper. Abandon an in-flight request.
    Cancel = 3,
    /// Helper → app. Terminal outcome of one request.
    Response = 4,
    /// Helper → app. Advisory; may be dropped without affecting correctness.
    Progress = 5,
    /// Helper → app. Terminal, and the pipe closes after it.
    Error = 6,
}

impl FrameKind {
    /// Frame kinds arrive as a single byte from a process on the other side of
    /// a trust boundary, so this is a total function with an explicit failure
    /// rather than a `transmute`.
    pub fn from_byte(byte: u8) -> Result<Self, ProtocolError> {
        match byte {
            1 => Ok(Self::Hello),
            2 => Ok(Self::Request),
            3 => Ok(Self::Cancel),
            4 => Ok(Self::Response),
            5 => Ok(Self::Progress),
            6 => Ok(Self::Error),
            other => Err(ProtocolError::UnknownFrameKind(other)),
        }
    }

    pub fn as_byte(self) -> u8 {
        self as u8
    }
}

/// A decoded frame: its kind and its still-unparsed payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(kind: FrameKind, payload: Vec<u8>) -> Self {
        Self { kind, payload }
    }

    /// Serialise `value` as the payload of a frame of `kind`.
    pub fn encode<T: Serialize>(kind: FrameKind, value: &T) -> Result<Vec<u8>, ProtocolError> {
        let payload =
            serde_json::to_vec(value).map_err(|e| ProtocolError::Encode(e.to_string()))?;
        if payload.len() > MAX_FRAME_BYTES {
            return Err(ProtocolError::FrameTooLarge {
                len: payload.len(),
                max: MAX_FRAME_BYTES,
            });
        }
        let mut out = Vec::with_capacity(payload.len() + 5);
        // `as u32` is safe: the length was just bounded by MAX_FRAME_BYTES.
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.push(kind.as_byte());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// Parse this frame's payload as `T`.
    pub fn decode<T: for<'de> Deserialize<'de>>(&self) -> Result<T, ProtocolError> {
        serde_json::from_slice(&self.payload).map_err(|e| ProtocolError::Decode(e.to_string()))
    }
}

/// Incremental frame reader.
///
/// Deliberately written against a byte buffer rather than a handle, so the
/// whole of framing is testable on a development machine that has no named
/// pipes (ADR-015 decision 11).
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buffer: Vec<u8>,
}

impl FrameDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append bytes as they arrive. A frame may be split across any number of
    /// calls, and several frames may arrive in one.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// Pull the next complete frame, if one has fully arrived.
    ///
    /// The length is validated against [`MAX_FRAME_BYTES`] as soon as the
    /// 5-byte header is available — before the payload is waited for, and
    /// certainly before any buffer is sized from it. A hostile 4 GiB length
    /// prefix therefore costs nothing.
    pub fn next_frame(&mut self) -> Result<Option<Frame>, ProtocolError> {
        if self.buffer.len() < 5 {
            return Ok(None);
        }
        let mut len_bytes = [0u8; 4];
        len_bytes.copy_from_slice(&self.buffer[..4]);
        let len = u32::from_le_bytes(len_bytes) as usize;
        if len > MAX_FRAME_BYTES {
            return Err(ProtocolError::FrameTooLarge {
                len,
                max: MAX_FRAME_BYTES,
            });
        }
        let kind = FrameKind::from_byte(self.buffer[4])?;
        if self.buffer.len() < 5 + len {
            return Ok(None);
        }
        let payload = self.buffer[5..5 + len].to_vec();
        self.buffer.drain(..5 + len);
        Ok(Some(Frame::new(kind, payload)))
    }

    /// Bytes buffered but not yet forming a complete frame. Used by the server
    /// loop to notice a peer that has stopped mid-frame.
    pub fn pending_bytes(&self) -> usize {
        self.buffer.len()
    }
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// First frame on the pipe. If `protocol` is not [`PROTOCOL_VERSION`] the
/// helper answers with one [`ErrorFrame`] and exits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Hello {
    pub protocol: u32,
}

/// One unit of privileged work.
///
/// `id` must increase strictly across a session; see [`crate::state`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub id: u64,
    pub op: Op,
}

/// Abandon an in-flight request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Cancel {
    pub id: u64,
}

/// The complete set of things an elevated OmniSpace process will do.
///
/// In a default build this enum has exactly one variant. The write verbs are
/// compiled in only with the `elevated-writes` feature, which is off unless the
/// binary is signed and installed machine-wide (ADR-015 decision 5) — so a
/// `delete` request against a default build does not fail an authorisation
/// check, it fails to deserialise.
///
/// `Recycle` is absent at every feature combination and always will be:
/// `IFileOperation` reaches the Recycle Bin through
/// `SHCreateItemFromParsingName`, which re-parses a string and reintroduces the
/// TOCTOU that handle-based validation exists to remove (ADR-015 decision 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum Op {
    /// List one directory's immediate children. The only verb available to an
    /// unsigned build, and the one that makes privileged scanning work.
    EnumerateDir { path: String },

    /// Permanently remove one file or one empty directory.
    ///
    /// No recursion flag: the app walks the tree and issues one request per
    /// item. That is chatty on purpose — it is the difference between deleting
    /// one wrong file and deleting one wrong tree.
    #[cfg(feature = "elevated-writes")]
    Delete { path: String },

    /// Rename within the same directory. Takes a bare name, never a path, so
    /// it cannot move anything anywhere.
    #[cfg(feature = "elevated-writes")]
    Rename { path: String, new_name: String },

    /// Move one item into an already-validated directory under the pinned root.
    #[cfg(feature = "elevated-writes")]
    Move {
        path: String,
        dest_dir: String,
        dest_name: String,
    },

    /// Copy one item into an already-validated directory under the pinned root.
    #[cfg(feature = "elevated-writes")]
    Copy {
        path: String,
        dest_dir: String,
        dest_name: String,
    },
}

impl Op {
    /// Short, stable name for journals and audit records.
    pub fn tag(&self) -> &'static str {
        match self {
            Self::EnumerateDir { .. } => "enumerateDir",
            #[cfg(feature = "elevated-writes")]
            Self::Delete { .. } => "delete",
            #[cfg(feature = "elevated-writes")]
            Self::Rename { .. } => "rename",
            #[cfg(feature = "elevated-writes")]
            Self::Move { .. } => "move",
            #[cfg(feature = "elevated-writes")]
            Self::Copy { .. } => "copy",
        }
    }

    /// Whether this verb changes anything on disk. Used to assert that a
    /// helper launched for the `enumerate` operation class cannot be handed a
    /// write, and to decide what the journal records.
    pub fn mutates(&self) -> bool {
        match self {
            Self::EnumerateDir { .. } => false,
            #[cfg(feature = "elevated-writes")]
            _ => true,
        }
    }

    /// The operation class this verb belongs to. A helper is launched for one
    /// class and refuses every verb outside it, so a scan elevation can never
    /// be talked into a mutation (ADR-015 decision 6).
    pub fn class(&self) -> OpClass {
        if self.mutates() {
            OpClass::Mutate
        } else {
            OpClass::Enumerate
        }
    }
}

/// What a single elevation was authorised for. Fixed on the command line at
/// launch, before the pipe exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OpClass {
    Enumerate,
    Mutate,
}

impl OpClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Enumerate => "enumerate",
            Self::Mutate => "mutate",
        }
    }

    /// Parsed from `--op-class`. Unknown values are refused rather than
    /// defaulted, so a typo cannot silently widen authority.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "enumerate" => Some(Self::Enumerate),
            "mutate" => Some(Self::Mutate),
            _ => None,
        }
    }
}

/// One directory entry. Metadata only — the helper never reads file contents,
/// and there is no field here that could carry any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    /// Set when the entry is a reparse point. The helper never follows one; it
    /// reports it so the scan can record it the same way the unelevated
    /// enumerator does.
    pub is_reparse: bool,
    pub size: u64,
    pub modified_ms: Option<i64>,
}

/// Terminal outcome of one request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Response {
    pub id: u64,
    pub result: OpResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum OpResult {
    /// `truncated` is set when the directory held more than
    /// [`MAX_ENTRIES_PER_RESPONSE`] children; the caller re-requests with a
    /// cursor rather than the helper streaming an unbounded list.
    Entries {
        entries: Vec<DirEntry>,
        truncated: bool,
    },
    /// A write verb completed.
    Done,
    /// The item was refused for a stated reason. Distinct from
    /// [`ErrorFrame`]: a refusal is per-request and the session continues.
    Refused { code: RefusalCode, message: String },
}

/// Advisory progress. Carries no path beyond what the caller already supplied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Progress {
    pub id: u64,
    pub done: u64,
    pub total: Option<u64>,
}

/// Session-fatal. The helper emits at most one, then closes the pipe and exits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ErrorFrame {
    pub code: ErrorCode,
    pub message: String,
    /// Present only for [`ErrorCode::ProtocolMismatch`], so the app can tell
    /// the user the helper is from a different build.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_protocol: Option<u32>,
}

/// Why the session ended. Each maps to a distinct process exit code so a
/// failure that happens before the pipe is usable is still diagnosable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// `Hello.protocol` was not [`PROTOCOL_VERSION`].
    ProtocolMismatch,
    /// A frame was malformed, oversized, or of an unknown kind.
    MalformedFrame,
    /// Frames arrived in an order the state machine does not permit — a second
    /// `Hello`, a request before `Hello`, a non-increasing id, or a second
    /// request while one was in flight.
    ProtocolViolation,
    /// The peer failed the checks in ADR-015 decision 4.
    PeerRejected,
    /// The launch arguments were not usable: bad root, unknown op class,
    /// missing pipe name.
    BadLaunchArguments,
    /// The pipe could not be created, most likely because the name was taken.
    PipeUnavailable,
    /// No request for the idle timeout.
    IdleTimeout,
}

impl ErrorCode {
    /// Process exit code. Distinct per cause (ADR-015 decision 10).
    pub fn exit_code(self) -> i32 {
        match self {
            Self::ProtocolMismatch => 10,
            Self::MalformedFrame => 11,
            Self::ProtocolViolation => 12,
            Self::PeerRejected => 13,
            Self::BadLaunchArguments => 14,
            Self::PipeUnavailable => 15,
            Self::IdleTimeout => 16,
        }
    }
}

/// Why one request was refused while the session continues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RefusalCode {
    /// The path failed syntactic policy — device namespace, data stream,
    /// reserved name, and the rest of the reject list.
    PathRejected,
    /// The path is syntactically fine but lies outside the pinned root.
    OutsideRoot,
    /// The verb is not in the operation class this helper was launched for.
    WrongOpClass,
    /// The target is a reparse point and this verb never follows one.
    ReparsePoint,
    /// The object vanished between the request and the open.
    NotFound,
    /// Windows refused the operation even with the elevated token.
    AccessDenied,
    /// The caller cancelled it.
    Cancelled,
    /// Anything else, with the OS code in the message.
    Failed,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Everything that can go wrong reading or writing the wire format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolError {
    UnknownFrameKind(u8),
    FrameTooLarge { len: usize, max: usize },
    Encode(String),
    Decode(String),
    VersionMismatch { got: u32, expected: u32 },
}

impl ProtocolError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::VersionMismatch { .. } => ErrorCode::ProtocolMismatch,
            _ => ErrorCode::MalformedFrame,
        }
    }
}

impl std::fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownFrameKind(byte) => write!(f, "unknown frame kind {byte}"),
            Self::FrameTooLarge { len, max } => {
                write!(f, "frame of {len} bytes exceeds the {max} byte limit")
            }
            Self::Encode(message) => write!(f, "could not encode frame: {message}"),
            Self::Decode(message) => write!(f, "could not decode frame: {message}"),
            Self::VersionMismatch { got, expected } => {
                write!(
                    f,
                    "peer speaks protocol {got}, this build speaks {expected}"
                )
            }
        }
    }
}

impl std::error::Error for ProtocolError {}

/// The whole of version negotiation: equality, or a refusal.
///
/// A free function rather than a method so it can be table-tested without a
/// connection (ADR-015 decision 11).
pub fn negotiate(remote: u32) -> Result<(), ProtocolError> {
    if remote == PROTOCOL_VERSION {
        Ok(())
    } else {
        Err(ProtocolError::VersionMismatch {
            got: remote,
            expected: PROTOCOL_VERSION,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn round_trip(kind: FrameKind, payload: &[u8]) -> Frame {
        let mut encoded = Vec::new();
        encoded.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        encoded.push(kind.as_byte());
        encoded.extend_from_slice(payload);
        let mut decoder = FrameDecoder::new();
        decoder.push(&encoded);
        decoder.next_frame().unwrap().unwrap()
    }

    #[test]
    fn a_frame_survives_encode_and_decode() {
        let request = Request {
            id: 7,
            op: Op::EnumerateDir {
                path: r"\\?\C:\Windows\System32".into(),
            },
        };
        let bytes = Frame::encode(FrameKind::Request, &request).unwrap();
        let mut decoder = FrameDecoder::new();
        decoder.push(&bytes);
        let frame = decoder.next_frame().unwrap().unwrap();
        assert_eq!(frame.kind, FrameKind::Request);
        assert_eq!(frame.decode::<Request>().unwrap(), request);
    }

    #[test]
    fn a_frame_split_across_reads_is_reassembled() {
        let bytes = Frame::encode(FrameKind::Hello, &Hello { protocol: 1 }).unwrap();
        let mut decoder = FrameDecoder::new();
        for byte in &bytes {
            assert_eq!(decoder.next_frame().unwrap(), None, "completed too early");
            decoder.push(&[*byte]);
        }
        let frame = decoder.next_frame().unwrap().unwrap();
        assert_eq!(frame.decode::<Hello>().unwrap().protocol, 1);
    }

    #[test]
    fn several_frames_in_one_read_come_out_in_order() {
        let mut bytes = Frame::encode(FrameKind::Hello, &Hello { protocol: 1 }).unwrap();
        bytes.extend(
            Frame::encode(
                FrameKind::Request,
                &Request {
                    id: 1,
                    op: Op::EnumerateDir {
                        path: "C:\\".into(),
                    },
                },
            )
            .unwrap(),
        );
        let mut decoder = FrameDecoder::new();
        decoder.push(&bytes);
        assert_eq!(
            decoder.next_frame().unwrap().unwrap().kind,
            FrameKind::Hello
        );
        assert_eq!(
            decoder.next_frame().unwrap().unwrap().kind,
            FrameKind::Request
        );
        assert_eq!(decoder.next_frame().unwrap(), None);
    }

    #[test]
    fn an_empty_payload_is_a_valid_frame() {
        let frame = round_trip(FrameKind::Cancel, &[]);
        assert!(frame.payload.is_empty());
    }

    /// The length prefix is attacker-controlled, so it must be rejected on the
    /// header alone — never used to size a buffer first.
    #[test]
    fn a_hostile_length_prefix_is_refused_before_any_allocation() {
        let mut decoder = FrameDecoder::new();
        decoder.push(&u32::MAX.to_le_bytes());
        decoder.push(&[FrameKind::Request.as_byte()]);
        assert_eq!(
            decoder.next_frame(),
            Err(ProtocolError::FrameTooLarge {
                len: u32::MAX as usize,
                max: MAX_FRAME_BYTES,
            })
        );
    }

    #[test]
    fn a_frame_one_byte_over_the_limit_is_refused() {
        let mut decoder = FrameDecoder::new();
        decoder.push(&((MAX_FRAME_BYTES + 1) as u32).to_le_bytes());
        decoder.push(&[FrameKind::Request.as_byte()]);
        assert!(matches!(
            decoder.next_frame(),
            Err(ProtocolError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn encoding_refuses_to_produce_an_oversized_frame() {
        let huge = Request {
            id: 1,
            op: Op::EnumerateDir {
                path: "x".repeat(MAX_FRAME_BYTES + 1),
            },
        };
        assert!(matches!(
            Frame::encode(FrameKind::Request, &huge),
            Err(ProtocolError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn an_unknown_frame_kind_is_an_error_not_a_skip() {
        let mut decoder = FrameDecoder::new();
        decoder.push(&0u32.to_le_bytes());
        decoder.push(&[99]);
        assert_eq!(
            decoder.next_frame(),
            Err(ProtocolError::UnknownFrameKind(99))
        );
    }

    #[test]
    fn every_frame_kind_survives_the_byte_round_trip() {
        for kind in [
            FrameKind::Hello,
            FrameKind::Request,
            FrameKind::Cancel,
            FrameKind::Response,
            FrameKind::Progress,
            FrameKind::Error,
        ] {
            assert_eq!(FrameKind::from_byte(kind.as_byte()).unwrap(), kind);
        }
    }

    #[test]
    fn version_negotiation_is_equality_and_nothing_else() {
        assert!(negotiate(PROTOCOL_VERSION).is_ok());
        for other in [0, PROTOCOL_VERSION + 1, u32::MAX] {
            assert_eq!(
                negotiate(other),
                Err(ProtocolError::VersionMismatch {
                    got: other,
                    expected: PROTOCOL_VERSION,
                }),
                "protocol {other} must not be accepted"
            );
        }
    }

    /// An older helper must not be talked into behaving like a newer one.
    #[test]
    fn a_lower_protocol_version_is_refused_rather_than_downgraded_to() {
        assert!(negotiate(PROTOCOL_VERSION.saturating_sub(1)).is_err());
    }

    #[test]
    fn an_unknown_field_is_rejected_rather_than_ignored() {
        let json = r#"{"id":1,"op":{"kind":"enumerateDir","path":"C:\\"},"elevate":true}"#;
        assert!(serde_json::from_str::<Request>(json).is_err());
    }

    #[test]
    fn an_unknown_operation_tag_is_rejected() {
        for tag in ["runShell", "exec", "setAcl", "elevate", "recycle"] {
            let json = format!(r#"{{"kind":"{tag}","path":"C:\\"}}"#);
            assert!(
                serde_json::from_str::<Op>(&json).is_err(),
                "`{tag}` must not deserialise into an operation"
            );
        }
    }

    /// The acceptance criterion from the phase brief, and
    /// SECURITY_AND_PRIVACY.md §14's last bullet, at the level where it is
    /// actually decided: there is no shape of JSON that produces a command.
    #[test]
    fn no_request_can_carry_a_command_line() {
        for json in [
            r#"{"id":1,"op":{"kind":"enumerateDir","path":"C:\\","command":"cmd.exe"}}"#,
            r#"{"id":1,"op":{"kind":"exec","command":"powershell -c calc"}}"#,
            r#"{"id":1,"op":{"kind":"enumerateDir","path":"C:\\"},"shell":"cmd"}"#,
        ] {
            assert!(
                serde_json::from_str::<Request>(json).is_err(),
                "accepted a request carrying a command: {json}"
            );
        }
    }

    /// Recycle is absent at every feature combination (ADR-015 decision 8).
    #[test]
    fn recycle_is_not_a_verb_even_with_writes_enabled() {
        assert!(serde_json::from_str::<Op>(r#"{"kind":"recycle","path":"C:\\a"}"#).is_err());
    }

    #[cfg(not(feature = "elevated-writes"))]
    #[test]
    fn a_default_build_has_no_write_verb_to_deserialise_into() {
        for json in [
            r#"{"kind":"delete","path":"C:\\a"}"#,
            r#"{"kind":"rename","path":"C:\\a","newName":"b"}"#,
            r#"{"kind":"move","path":"C:\\a","destDir":"C:\\b","destName":"a"}"#,
            r#"{"kind":"copy","path":"C:\\a","destDir":"C:\\b","destName":"a"}"#,
        ] {
            assert!(
                serde_json::from_str::<Op>(json).is_err(),
                "a build without `elevated-writes` accepted {json}"
            );
        }
    }

    #[cfg(not(feature = "elevated-writes"))]
    #[test]
    fn a_default_build_mutates_nothing() {
        let op = Op::EnumerateDir {
            path: "C:\\".into(),
        };
        assert!(!op.mutates());
        assert_eq!(op.class(), OpClass::Enumerate);
    }

    #[cfg(feature = "elevated-writes")]
    #[test]
    fn write_verbs_report_themselves_as_mutating() {
        for op in [
            Op::Delete {
                path: "C:\\a".into(),
            },
            Op::Rename {
                path: "C:\\a".into(),
                new_name: "b".into(),
            },
            Op::Move {
                path: "C:\\a".into(),
                dest_dir: "C:\\b".into(),
                dest_name: "a".into(),
            },
            Op::Copy {
                path: "C:\\a".into(),
                dest_dir: "C:\\b".into(),
                dest_name: "a".into(),
            },
        ] {
            assert!(op.mutates(), "{} must be classed as a mutation", op.tag());
            assert_eq!(op.class(), OpClass::Mutate);
        }
    }

    /// Destinations are a directory plus a bare name. If this ever became a
    /// single free-form path, `move` would be an arbitrary-write primitive
    /// (ADR-015 decision 10).
    #[cfg(feature = "elevated-writes")]
    #[test]
    fn a_destination_is_a_directory_and_a_name_never_one_path() {
        let json = r#"{"kind":"move","path":"C:\\a","destination":"C:\\Windows\\evil.dll"}"#;
        assert!(serde_json::from_str::<Op>(json).is_err());
    }

    #[test]
    fn an_unknown_op_class_is_refused_rather_than_defaulted() {
        assert_eq!(OpClass::parse("enumerate"), Some(OpClass::Enumerate));
        assert_eq!(OpClass::parse("mutate"), Some(OpClass::Mutate));
        for bogus in ["", "Enumerate", "all", "shell", "mutate "] {
            assert_eq!(OpClass::parse(bogus), None, "`{bogus}` must not parse");
        }
    }

    #[test]
    fn every_error_code_has_its_own_exit_code() {
        let codes = [
            ErrorCode::ProtocolMismatch,
            ErrorCode::MalformedFrame,
            ErrorCode::ProtocolViolation,
            ErrorCode::PeerRejected,
            ErrorCode::BadLaunchArguments,
            ErrorCode::PipeUnavailable,
            ErrorCode::IdleTimeout,
        ];
        let mut seen: Vec<i32> = codes.iter().map(|c| c.exit_code()).collect();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(seen.len(), before, "two causes share an exit code");
        assert!(seen.iter().all(|c| *c > 0), "success must not be a failure");
    }

    /// Golden vectors: the wire format must not drift silently, because the app
    /// and helper are separately compiled artefacts.
    #[test]
    fn the_wire_shape_is_what_the_adr_documents() {
        let hello = serde_json::to_string(&Hello { protocol: 1 }).unwrap();
        assert_eq!(hello, r#"{"protocol":1}"#);

        let request = serde_json::to_string(&Request {
            id: 3,
            op: Op::EnumerateDir {
                path: "C:\\x".into(),
            },
        })
        .unwrap();
        assert_eq!(
            request,
            r#"{"id":3,"op":{"kind":"enumerateDir","path":"C:\\x"}}"#
        );

        let refused = serde_json::to_string(&Response {
            id: 3,
            result: OpResult::Refused {
                code: RefusalCode::OutsideRoot,
                message: "outside the pinned root".into(),
            },
        })
        .unwrap();
        assert_eq!(
            refused,
            r#"{"id":3,"result":{"kind":"refused","code":"outsideRoot","message":"outside the pinned root"}}"#
        );
    }
}
