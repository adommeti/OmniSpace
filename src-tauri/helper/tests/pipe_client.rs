//! Live-pipe proof of issue #27: the real `omnispace-helper` binary, spawned
//! directly (never through `ShellExecuteEx`/`runas` — elevation itself is
//! never exercised in CI, ADR-015), answering the real
//! [`omnispace_helper::client`] over a real named pipe.
//!
//! Everything in `client::mod` is already unit-tested against fakes on macOS;
//! what only this file can prove is that the fakes were honest — that a real
//! `CreateFileW` connects, that `GetNamedPipeServerProcessId` really does name
//! the process this test spawned, and that the helper this test's own build
//! produces really does speak the protocol `client::mod`'s tests assume it
//! does.
//!
//! `#![cfg(windows)]` at the top of the file (not per-test): on every other
//! platform this file compiles to nothing, exactly like
//! `tests/uac_fixture.rs`. It is, however, type-checked on macOS by
//! `cargo clippy -p omnispace-helper --target x86_64-pc-windows-msvc
//! --all-targets -- -D warnings` — CI is this file's first *execution*, not
//! its first compile. Unlike `windows_scanner.rs`'s environment-dependent
//! SKIP lines, there is no SKIP path here: both ends run at whatever
//! integrity this process itself has, so nothing about this file depends on
//! being elevated.

#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use omnispace_helper::args::pipe_path_for;
use omnispace_helper::client::pipe::{
    current_process_identity, enumerate_over_pipe, CancelSignal, PipeTransport, ServerProcess,
};
use omnispace_helper::client::{
    ClientError, Conversation, Dir, EntrySink, SinkError, Transport, WalkLimits,
};
use omnispace_helper::protocol::{DirEntry, Op, RefusalCode, PROTOCOL_VERSION};

// ---------------------------------------------------------------------------
// Test fixtures
// ---------------------------------------------------------------------------

static PIPE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A pipe name shaped exactly the way `omnispace_helper::args::LaunchArgs`
/// requires: `omnispace-helper-` followed by 32 lowercase hex characters. Not
/// a CSPRNG draw — that is `elevation::launch::new_pipe_name` in the app
/// crate, which this crate must not depend on — just enough entropy (pid,
/// time, a per-process counter) that two tests running in the same process
/// never collide.
fn unique_pipe_name() -> String {
    let counter = PIPE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    format!(
        "omnispace-helper-{:08x}{:08x}{:08x}{:08x}",
        std::process::id(),
        (nanos >> 32) as u32,
        nanos as u32,
        counter as u32,
    )
}

/// A private directory this test can enumerate, cleaned up on drop. Built
/// from `std::fs` under `std::env::temp_dir()`, exactly the shape the phase
/// brief specifies, so no manifest or fixture setup is needed to run this
/// file.
struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let counter = PIPE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnispace-pipe-client-test-{}-{counter}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create the sandbox root");
        Self { dir }
    }

    fn root(&self) -> &Path {
        &self.dir
    }

    fn root_string(&self) -> String {
        self.dir.to_string_lossy().into_owned()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The six flags every helper launch needs, in the shape
/// `omnispace_helper::args::LaunchArgs::parse` requires. Passed to
/// `std::process::Command::args`, which hands each element to the child as
/// its own argv slot — unlike the app's real `ShellExecuteEx` path, nothing
/// here needs the quoting `elevation::launch::helper_command_line` applies,
/// because there is no shell in between.
fn base_args(
    pipe: &str,
    root: &str,
    protocol: u32,
    caller_pid: u32,
    caller_created: u64,
) -> Vec<String> {
    vec![
        format!("--protocol={protocol}"),
        format!("--pipe={pipe}"),
        format!("--root={root}"),
        "--op-class=enumerate".to_string(),
        format!("--caller-pid={caller_pid}"),
        format!("--caller-created={caller_created}"),
    ]
}

fn spawn_helper(args: &[String]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_omnispace-helper"))
        .args(args)
        .spawn()
        .expect("the helper binary must spawn")
}

/// Launch a helper bound to `sandbox`, authorised for this test process
/// itself, and hand back both the child and the [`ServerProcess`] the client
/// should expect to find serving its pipe.
fn spawn_for(sandbox: &Sandbox, pipe: &str) -> (Child, ServerProcess) {
    let (caller_pid, caller_created) =
        current_process_identity().expect("read this test process's own identity");
    let child = spawn_helper(&base_args(
        pipe,
        &sandbox.root_string(),
        PROTOCOL_VERSION,
        caller_pid,
        caller_created,
    ));
    let server = ServerProcess(child.as_raw_handle() as usize);
    (child, server)
}

// ---------------------------------------------------------------------------
// A recording sink
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum SinkEvent {
    Entries { path: String, names: Vec<String> },
    Refused { path: String, code: RefusalCode },
}

/// Records what the walk hands it and allocates keys sequentially, starting
/// above the root's own key of 1 — the same shape as `client::mod`'s own test
/// sink, rebuilt here because integration tests are a separate compilation
/// unit and cannot reach that one.
struct RecordingSink {
    root: Dir,
    next_key: u64,
    events: Vec<SinkEvent>,
    /// A directory to delete from disk the moment it is seen in a listing —
    /// how this file proves a mid-session refusal without touching an ACL:
    /// by the time the walk requests it, it has vanished, and the helper's
    /// own `RefusalCode::NotFound` path answers exactly as it would for any
    /// directory removed between enumeration and open.
    vanish_on_sight: Option<PathBuf>,
}

impl RecordingSink {
    fn new(root_path: &str) -> Self {
        Self {
            root: Dir {
                path: root_path.to_string(),
                key: 1,
                depth: 0,
            },
            next_key: 2,
            events: Vec::new(),
            vanish_on_sight: None,
        }
    }

    fn vanishing(root_path: &str, target: PathBuf) -> Self {
        Self {
            vanish_on_sight: Some(target),
            ..Self::new(root_path)
        }
    }

    fn events(&self) -> &[SinkEvent] {
        &self.events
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
        _truncated: bool,
    ) -> Result<Vec<omnispace_helper::client::Child>, SinkError> {
        self.events.push(SinkEvent::Entries {
            path: dir.path.clone(),
            names: entries.iter().map(|e| e.name.clone()).collect(),
        });
        let mut children = Vec::new();
        for entry in &entries {
            if !entry.is_dir {
                continue;
            }
            if let Some(target) = &self.vanish_on_sight {
                if target.file_name().and_then(|n| n.to_str()) == Some(entry.name.as_str()) {
                    let _ = std::fs::remove_dir(target);
                }
            }
            children.push(omnispace_helper::client::Child {
                name: entry.name.clone(),
                key: self.next_key,
            });
            self.next_key += 1;
        }
        Ok(children)
    }

    fn refused(&mut self, dir: &Dir, code: RefusalCode, _message: &str) -> Result<(), SinkError> {
        self.events.push(SinkEvent::Refused {
            path: dir.path.clone(),
            code,
        });
        Ok(())
    }

    fn not_read(&mut self, _dir: &Dir, _reason: &str) -> Result<(), SinkError> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// The whole happy path, over a real pipe: connect, handshake, walk a
/// two-level tree, and the helper exits 0 once its one client hangs up.
#[test]
fn the_client_connects_completes_the_handshake_and_enumerates() {
    let sandbox = Sandbox::new();
    std::fs::create_dir(sandbox.root().join("docs")).expect("create docs/");
    std::fs::write(sandbox.root().join("docs").join("report.txt"), b"hi").expect("write a file");
    std::fs::write(sandbox.root().join("a.txt"), b"hi").expect("write a file");

    let pipe = unique_pipe_name();
    let (mut helper, server) = spawn_for(&sandbox, &pipe);
    let cancel = CancelSignal::new().expect("create a cancel event");
    let mut sink = RecordingSink::new(&sandbox.root_string());

    let outcome = enumerate_over_pipe(
        &pipe,
        server,
        &sandbox.root_string(),
        WalkLimits::default(),
        cancel,
        &mut sink,
    )
    .expect("a real helper must answer the real client");

    assert_eq!(outcome.dirs_requested, 2);
    // Every entry the helper reports, directories included: `docs` and `a.txt`
    // under the root, then `report.txt` under `docs`. The same shape is pinned
    // at 3 by `client::tests` and by the against-the-real-Session test, so a
    // count of 2 here would have contradicted both.
    assert_eq!(outcome.entries_seen, 3);
    assert_eq!(outcome.refusals, 0);
    let root = sandbox.root_string();
    assert!(sink.events().iter().any(|e| matches!(
        e,
        SinkEvent::Entries { path, names } if *path == root && names.contains(&"docs".to_string()) && names.contains(&"a.txt".to_string())
    )));
    assert!(sink.events().iter().any(|e| matches!(
        e,
        SinkEvent::Entries { path, names } if path.ends_with("docs") && names == &["report.txt".to_string()]
    )));

    let status = helper.wait().expect("the helper must exit");
    assert!(
        status.success(),
        "a completed session must exit 0: {status:?}"
    );
}

/// THE PID ASSERTION, both ways: the process the app launched is accepted,
/// and a distinct process claiming to be it is refused before a `Hello` is
/// ever sent.
#[test]
fn the_serving_process_id_must_equal_the_launched_process() {
    let sandbox = Sandbox::new();
    let real_pipe = unique_pipe_name();
    let (mut real_helper, _) = spawn_for(&sandbox, &real_pipe);

    // A second, distinct process — itself a helper instance idling on a pipe
    // nobody connects to — stands in for "the wrong process": alive for the
    // whole check, with a pid this test can independently confirm differs
    // from the real helper's.
    let decoy_pipe = unique_pipe_name();
    let (mut decoy, _) = spawn_for(&sandbox, &decoy_pipe);
    let decoy_as_server = ServerProcess(decoy.as_raw_handle() as usize);

    let cancel = CancelSignal::new().expect("create a cancel event");
    let mut sink = RecordingSink::new(&sandbox.root_string());
    let err = enumerate_over_pipe(
        &real_pipe,
        decoy_as_server,
        &sandbox.root_string(),
        WalkLimits::default(),
        cancel,
        &mut sink,
    )
    .expect_err("a client expecting the decoy's pid must refuse the real helper's pipe");

    match err {
        ClientError::PidMismatch { expected, actual } => {
            assert_eq!(expected, decoy.id(), "expected pid must be the decoy's");
            assert_eq!(
                actual,
                real_helper.id(),
                "actual pid must be the real helper's"
            );
        }
        other => panic!("expected PidMismatch, got {other:?}"),
    }
    // No `Hello` was ever sent: `enumerate_over_pipe` returns from
    // `PipeTransport::connect` via `?` before `Conversation::new` is even
    // constructed, so the mismatch above is proof enough by construction.
    // What this assertion adds is that the real helper — which accepted and
    // authenticated this test process as its one legitimate client — simply
    // saw that client disconnect and exited cleanly, rather than hanging or
    // crashing because of the mismatch this test deliberately caused.
    let status = real_helper.wait().expect("the real helper must exit");
    assert!(
        status.success(),
        "the real helper must exit 0 once its client disconnects without ever sending a hello: {status:?}"
    );

    let _ = decoy.kill();
    let _ = decoy.wait();
}

/// The in-band half of acceptance criterion 4: a real `Session::on_hello`
/// rejecting a real, deliberately wrong protocol number reaches the client as
/// `ClientError::ProtocolMismatch`.
#[test]
fn a_protocol_mismatch_reply_is_reported_as_a_mismatch() {
    let sandbox = Sandbox::new();
    let pipe = unique_pipe_name();
    let (mut helper, server) = spawn_for(&sandbox, &pipe);

    let cancel = CancelSignal::new().expect("create a cancel event");
    let pipe_path = pipe_path_for(&pipe);
    let transport = PipeTransport::connect(&pipe_path, server, cancel, Duration::from_secs(30))
        .expect("the pid assertion must pass for the process this test just launched");
    let mut conversation = Conversation::with_protocol(transport, PROTOCOL_VERSION + 1);
    conversation
        .hello()
        .expect("writing a hello frame never fails on its own");
    let err = conversation
        .request(Op::EnumerateDir {
            path: sandbox.root_string(),
        })
        .expect_err("a protocol the real helper does not speak must be refused");
    assert_eq!(
        err,
        ClientError::ProtocolMismatch {
            app: PROTOCOL_VERSION + 1,
            helper: PROTOCOL_VERSION,
        }
    );

    let status = helper.wait().expect("the helper must exit");
    assert_eq!(
        status.code(),
        Some(10),
        "ErrorCode::ProtocolMismatch's own exit code"
    );
}

/// The out-of-band half of acceptance criterion 4: a helper whose own
/// command line names a protocol it does not speak refuses to launch at all
/// (`LaunchArgs::parse`), so no pipe is ever created for the client to find.
#[test]
fn a_helper_launched_with_the_wrong_protocol_exits_before_the_pipe() {
    let sandbox = Sandbox::new();
    let pipe = unique_pipe_name();
    let (caller_pid, caller_created) =
        current_process_identity().expect("read this test process's own identity");
    let mut helper = spawn_helper(&base_args(
        &pipe,
        &sandbox.root_string(),
        PROTOCOL_VERSION + 1,
        caller_pid,
        caller_created,
    ));
    let server = ServerProcess(helper.as_raw_handle() as usize);

    let cancel = CancelSignal::new().expect("create a cancel event");
    let mut sink = RecordingSink::new(&sandbox.root_string());
    let err = enumerate_over_pipe(
        &pipe,
        server,
        &sandbox.root_string(),
        WalkLimits::default(),
        cancel,
        &mut sink,
    )
    .expect_err("a helper that refuses its own command line must never open a pipe");
    assert_eq!(err, ClientError::HelperExited { exit_code: 14 });

    let status = helper.wait().expect("the helper must exit");
    assert_eq!(status.code(), Some(14), "ErrorCode::BadLaunchArguments");
}

/// A directory that vanishes between being listed and being opened is
/// reported to the sink and the session continues — the acceptance criterion
/// "scan errors are preserved, never silently skipped" for the elevated path.
#[test]
fn a_refused_directory_is_reported_and_the_session_continues() {
    let sandbox = Sandbox::new();
    let vanishing = sandbox.root().join("vanishing");
    std::fs::create_dir(&vanishing).expect("create the directory that will vanish");
    std::fs::create_dir(sandbox.root().join("stays")).expect("create a directory that stays");

    let pipe = unique_pipe_name();
    let (mut helper, server) = spawn_for(&sandbox, &pipe);
    let cancel = CancelSignal::new().expect("create a cancel event");
    let mut sink = RecordingSink::vanishing(&sandbox.root_string(), vanishing);

    let outcome = enumerate_over_pipe(
        &pipe,
        server,
        &sandbox.root_string(),
        WalkLimits::default(),
        cancel,
        &mut sink,
    )
    .expect("a per-directory refusal must not end the session");

    assert_eq!(outcome.refusals, 1);
    assert!(sink.events().iter().any(|e| matches!(
        e,
        SinkEvent::Refused { path, code } if path.ends_with("vanishing") && *code == RefusalCode::NotFound
    )));
    assert!(sink
        .events()
        .iter()
        .any(|e| matches!(e, SinkEvent::Entries { path, .. } if path.ends_with("stays"))));

    let status = helper.wait().expect("the helper must exit");
    assert!(
        status.success(),
        "a refusal must not fail the session: {status:?}"
    );
}

/// A cancel signalled from another thread unblocks a read that is already
/// parked in the kernel — the acceptance test for `HelperSession::cancel`
/// being able to stop a task that is mid-wait, not merely one that has not
/// started yet.
#[test]
fn cancelling_unblocks_a_blocked_read() {
    let sandbox = Sandbox::new();
    let pipe = unique_pipe_name();
    let (mut helper, server) = spawn_for(&sandbox, &pipe);
    let cancel = CancelSignal::new().expect("create a cancel event");
    let pipe_path = pipe_path_for(&pipe);
    let mut transport =
        PipeTransport::connect(&pipe_path, server, cancel.clone(), Duration::from_secs(30))
            .expect("connect to the helper this test just launched");

    let cancel_from_elsewhere = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        cancel_from_elsewhere.signal();
    });

    // Nothing was ever written for the helper to answer, so nothing but the
    // cancel above can end this read.
    let mut buf = [0u8; 256];
    let started = Instant::now();
    let err = transport
        .read_some(&mut buf)
        .expect_err("an unblocked read with nothing sent can only mean cancellation");
    assert_eq!(err, ClientError::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancellation must unblock the read promptly, took {:?}",
        started.elapsed()
    );

    let _ = helper.kill();
    let _ = helper.wait();
}

/// Issue #27, finding 3: unlike every other wait in `PipeTransport::connect`,
/// the `ERROR_PIPE_BUSY` branch used to hand `WaitNamedPipeW` the *entire*
/// remaining deadline (up to 60s in production) with no cancel handle in that
/// call, so a cancel arriving while the pipe was busy sat unnoticed until
/// that one call happened to return. This occupies the helper's one pipe
/// instance with a real connected client first, so the second connect
/// attempt hits a genuine `ERROR_PIPE_BUSY` (not a simulated one), then
/// signals cancel shortly after and requires the connect to give up quickly
/// rather than block for anywhere near its 30-second `timeout`.
#[test]
fn cancelling_while_the_pipe_is_busy_unblocks_promptly() {
    let sandbox = Sandbox::new();
    let pipe = unique_pipe_name();
    let (mut helper, server) = spawn_for(&sandbox, &pipe);
    let pipe_path = pipe_path_for(&pipe);

    // The helper's pipe is `FILE_FLAG_FIRST_PIPE_INSTANCE`, one instance
    // ever (`crate::pipe::Server::create`). This connection occupies it for
    // the rest of the test, so every later `CreateFileW` against this name
    // returns ERROR_PIPE_BUSY rather than ERROR_FILE_NOT_FOUND.
    let holder_cancel = CancelSignal::new().expect("create a cancel event");
    let _holder =
        PipeTransport::connect(&pipe_path, server, holder_cancel, Duration::from_secs(30))
            .expect("the first connection must occupy the pipe's one instance");

    let cancel = CancelSignal::new().expect("create a cancel event");
    let cancel_from_elsewhere = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        cancel_from_elsewhere.signal();
    });

    let started = Instant::now();
    // `.expect_err` needs `PipeTransport: Debug` for its panic message on the
    // `Ok` path, which it deliberately is not (it wraps a live handle) — so
    // this matches by hand instead.
    let err = match PipeTransport::connect(&pipe_path, server, cancel, Duration::from_secs(30)) {
        Ok(_) => panic!("a pipe that stays busy for the whole test can only end in cancellation"),
        Err(err) => err,
    };
    assert_eq!(err, ClientError::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "cancellation must unblock a connect stuck on ERROR_PIPE_BUSY promptly, took {:?}",
        started.elapsed()
    );

    let _ = helper.kill();
    let _ = helper.wait();
}

/// The ordinary shutdown path: a client that completes the handshake, asks
/// for nothing, and simply closes its end. The helper's own idle timeout is
/// 30 minutes, so this exiting quickly and successfully is the "peer closed
/// the connection" branch, not the idle one.
#[test]
fn the_helper_exits_zero_when_the_client_closes_the_pipe() {
    let sandbox = Sandbox::new();
    let pipe = unique_pipe_name();
    let (mut helper, server) = spawn_for(&sandbox, &pipe);
    let cancel = CancelSignal::new().expect("create a cancel event");
    let pipe_path = pipe_path_for(&pipe);
    {
        let transport = PipeTransport::connect(&pipe_path, server, cancel, Duration::from_secs(30))
            .expect("connect to the helper this test just launched");
        let mut conversation = Conversation::new(transport);
        conversation
            .hello()
            .expect("writing a hello frame never fails on its own");
        // `conversation`, and the `PipeTransport` it owns, drop here — closing
        // this test's end of the pipe without a single request ever sent.
    }

    let status = helper.wait().expect("the helper must exit");
    assert!(
        status.success(),
        "closing the pipe with nothing outstanding must be a clean exit: {status:?}"
    );
}
