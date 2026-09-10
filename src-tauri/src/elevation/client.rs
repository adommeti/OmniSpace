//! The seam between the app and one elevated helper.
//!
//! One trait, three implementations — the shape this repository already uses
//! for `FileMutator`, `Scanner` and `SecretStore`: a real backend on the
//! platform that has the mechanism, an implementation that refuses with a
//! stated reason everywhere else, and an in-memory fake so the state machine
//! above it is fully tested on a development machine.
//!
//! **What this type is not allowed to hold.** No [`crate::app_state::AppState`],
//! no `OperationManager`, no catalog handle, no secret store, no provider. This
//! is the same discipline as ADR-014 decision 2, where the AI tool context was
//! narrowed to three read handles so the mutation executor became unreachable
//! *by type* rather than by review comment. Here the stakes are higher: a
//! client that could reach `OperationManager` would be an elevated path into
//! the unelevated mutation executor, which is precisely the "general privileged
//! command runner" ARCHITECTURE.md §11 prohibits twice. Everything below takes
//! strings and returns strings.
//!
//! **Authority is fixed before the pipe exists.** `start_enumeration` takes the
//! root and the operation class and puts both on the helper's command line, so
//! no frame that arrives later can widen either (ADR-015 decision 6). The class
//! is [`omnispace_helper::protocol::OpClass`] — the helper's own type, not a
//! copy of it, because a second definition is a second thing to keep in step.

use std::sync::{Arc, Condvar, Mutex, PoisonError};

use omnispace_helper::client::EntrySink;
use omnispace_helper::protocol::OpClass;

use crate::error::AppResult;

use super::capability::{elevation_unavailable, ElevationCapabilities, NON_WINDOWS_REASON};

/// What one elevation request produced, once the user has answered the prompt.
pub enum ElevationOutcome {
    /// The user consented and the helper is running.
    Consented(Box<dyn ElevationSession>),
    /// The user dismissed the UAC prompt — Win32 `ERROR_CANCELLED` (1223).
    ///
    /// A normal outcome, not an error, and it must stay one all the way to the
    /// UI (ADR-015 decision 1). Turning it into an error would make declining
    /// look like a malfunction and invite a retry loop against a prompt the
    /// user has already refused once.
    Declined,
}

impl std::fmt::Debug for ElevationOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Consented(_) => f.write_str("Consented"),
            Self::Declined => f.write_str("Declined"),
        }
    }
}

/// A live elevated helper, from the app's side.
pub trait ElevationSession: Send + Sync {
    /// Block until the helper has finished its task and exited, driving `sink`
    /// with whatever it enumerates along the way. The caller reads how much
    /// was enumerated back off the sink (`ElevationGraft::entries_seen`)
    /// afterwards — this returns only whether the session itself succeeded.
    fn run(&self, sink: &mut dyn EntrySink) -> AppResult<()>;

    /// Ask the helper to stop. Idempotent, and safe to call from another
    /// thread while [`ElevationSession::run`] is blocked.
    fn cancel(&self);
}

/// Request one elevation. Deliberately two methods and no more.
pub trait ElevationClient: Send + Sync {
    /// What this build and this machine can honestly offer.
    fn capabilities(&self) -> ElevationCapabilities;

    /// Raise one UAC prompt for `root`, bounded to `op_class`, and return once
    /// the user has answered it.
    fn start_enumeration(&self, root: &str, op_class: OpClass) -> AppResult<ElevationOutcome>;
}

// ---------------------------------------------------------------------------
// The refusal
// ---------------------------------------------------------------------------

/// Used on every platform without UAC, and on Windows when the helper is
/// missing or fails [`super::launch::check_helper_path`].
///
/// Refuses loudly and carries the reason with it, the way
/// [`crate::security::UnavailableSecretStore`] refuses rather than writing a
/// key somewhere unprotected. Silently returning an empty result would leave
/// the user believing a protected folder really is empty.
pub struct UnavailableElevationClient {
    reason: String,
}

impl UnavailableElevationClient {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }

    /// The reason used on macOS and Linux (ADR-005, ADR-015 decision 1).
    pub fn non_windows() -> Self {
        Self::new(NON_WINDOWS_REASON)
    }

    pub fn reason(&self) -> &str {
        &self.reason
    }
}

impl ElevationClient for UnavailableElevationClient {
    fn capabilities(&self) -> ElevationCapabilities {
        ElevationCapabilities::unsupported(self.reason.clone())
    }

    fn start_enumeration(&self, _root: &str, _op_class: OpClass) -> AppResult<ElevationOutcome> {
        Err(elevation_unavailable(self.reason.clone()))
    }
}

// ---------------------------------------------------------------------------
// The fake
// ---------------------------------------------------------------------------

/// One scripted answer for [`FakeElevationClient`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeOutcome {
    /// Consent given; the session enumerates this many entries and exits.
    Enumerated(u64),
    /// Consent given; the session fails partway through.
    Failed(String),
    /// The prompt was dismissed.
    Declined,
    /// The launch itself failed — a missing helper, a refused path.
    LaunchFailed(String),
}

/// A latch, so a test can hold a fake at a chosen point and drive the states a
/// real elevation only reaches while something is genuinely in flight.
///
/// Real elevation is slow in exactly two places — waiting for the user to
/// answer the prompt, and waiting for the helper to finish — and both are
/// precisely where cancellation has to behave. Without a latch those windows
/// close before a test can observe them, and the cancellation paths would be
/// asserted by reading rather than by running.
#[derive(Default)]
pub struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn open(&self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_all();
    }

    pub fn wait(&self) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        while !*open {
            open = self
                .changed
                .wait(open)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

/// In-memory helper for tests: no process, no pipe, no prompt.
///
/// It records what it was asked for so a test can assert the *bounding* — that
/// the root and the operation class the service passed are the ones that would
/// have gone on the command line (ADR-015 decision 6).
pub struct FakeElevationClient {
    capabilities: ElevationCapabilities,
    script: Mutex<Vec<FakeOutcome>>,
    calls: Mutex<Vec<(String, OpClass)>>,
    cancelled: Arc<Mutex<bool>>,
    cancel_gate: Arc<Gate>,
    /// Held closed while a test wants the task to stay in `requesting`.
    prompt_gate: Option<Arc<Gate>>,
    /// Sessions block in `run` until cancelled.
    session_blocks: bool,
}

impl FakeElevationClient {
    /// A client that consents and enumerates `entries` for every request.
    pub fn enumerating(entries: u64) -> Self {
        Self::scripted(vec![FakeOutcome::Enumerated(entries)])
    }

    /// Answers `script` in order; the last entry repeats once exhausted, so a
    /// test only scripts the outcomes it cares about.
    pub fn scripted(script: Vec<FakeOutcome>) -> Self {
        Self {
            capabilities: ElevationCapabilities::supported_with(
                "C:\\Program Files\\OmniSpace\\omnispace-helper.exe",
            ),
            script: Mutex::new(script),
            calls: Mutex::new(Vec::new()),
            cancelled: Arc::new(Mutex::new(false)),
            cancel_gate: Gate::new(),
            prompt_gate: None,
            session_blocks: false,
        }
    }

    /// Sessions from this client stay in `run` until they are cancelled, the
    /// way a real helper stays alive until its task finishes.
    pub fn blocking_sessions(mut self) -> Self {
        self.session_blocks = true;
        self
    }

    /// Hold the consent prompt closed until `gate` is opened.
    pub fn with_prompt_gate(mut self, gate: Arc<Gate>) -> Self {
        self.prompt_gate = Some(gate);
        self
    }

    /// Every `(root, op_class)` this client was asked for, in order.
    pub fn calls(&self) -> Vec<(String, OpClass)> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether the session was asked to stop.
    pub fn was_cancelled(&self) -> bool {
        *self
            .cancelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn next(&self) -> FakeOutcome {
        let mut script = self.script.lock().unwrap_or_else(PoisonError::into_inner);
        if script.len() > 1 {
            script.remove(0)
        } else {
            script.first().cloned().unwrap_or(FakeOutcome::Declined)
        }
    }

    fn session(&self, result: Result<u64, String>) -> Box<dyn ElevationSession> {
        Box::new(FakeSession {
            result,
            cancelled: Arc::clone(&self.cancelled),
            gate: Arc::clone(&self.cancel_gate),
            blocks: self.session_blocks,
        })
    }
}

impl ElevationClient for FakeElevationClient {
    fn capabilities(&self) -> ElevationCapabilities {
        self.capabilities.clone()
    }

    fn start_enumeration(&self, root: &str, op_class: OpClass) -> AppResult<ElevationOutcome> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((root.to_string(), op_class));
        if let Some(gate) = &self.prompt_gate {
            gate.wait();
        }
        match self.next() {
            FakeOutcome::Declined => Ok(ElevationOutcome::Declined),
            FakeOutcome::LaunchFailed(why) => Err(elevation_unavailable(why)),
            FakeOutcome::Enumerated(entries) => {
                Ok(ElevationOutcome::Consented(self.session(Ok(entries))))
            }
            FakeOutcome::Failed(why) => Ok(ElevationOutcome::Consented(self.session(Err(why)))),
        }
    }
}

struct FakeSession {
    result: Result<u64, String>,
    cancelled: Arc<Mutex<bool>>,
    gate: Arc<Gate>,
    blocks: bool,
}

impl ElevationSession for FakeSession {
    fn run(&self, sink: &mut dyn EntrySink) -> AppResult<()> {
        if self.blocks {
            self.gate.wait();
        }
        match &self.result {
            // A real session drives `sink` one directory listing at a time;
            // this fake has no tree to walk, so it reports `entries`
            // synthetic children of the root in one batch. What the service
            // tests care about is that *something* reached the sink and that
            // `ElevationTask.entries_seen` reflects it — not the shape of a
            // walk this fake never performs.
            Ok(entries) => {
                push_synthetic_entries(sink, *entries);
                Ok(())
            }
            Err(why) => Err(session_failed(why.clone())),
        }
    }

    fn cancel(&self) {
        *self
            .cancelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = true;
        self.gate.open();
    }
}

/// Feed `sink` `count` synthetic directory entries under its own root. Used
/// only by [`FakeSession`], which stands in for a real elevated enumeration in
/// tests without a helper, a pipe or a tree to walk.
fn push_synthetic_entries(sink: &mut dyn EntrySink, count: u64) {
    if count == 0 {
        return;
    }
    let root = sink.root();
    let entries = (0..count)
        .map(|i| omnispace_helper::protocol::DirEntry {
            name: format!("fake-entry-{i}"),
            is_dir: false,
            is_reparse: false,
            size: 0,
            modified_ms: None,
        })
        .collect();
    // Best-effort: a sink that refuses this batch fails the walk it would
    // have refused for real too; `FakeSession::run`'s `Ok(())` still matches
    // what a real session reports when the sink itself is what stopped it.
    let _ = sink.entries(&root, entries, false);
}

/// One code for "the elevated session did not finish", shared by the fake and
/// the Windows client so the UI has a single case to render.
pub(crate) fn session_failed(details: impl Into<String>) -> crate::error::AppError {
    crate::error::AppError::new(
        crate::error::ErrorCategory::Permission,
        "ELEVATION_SESSION_FAILED",
        "The elevated task did not finish.",
    )
    .with_details(details)
}

// ---------------------------------------------------------------------------
// The real one
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub use self::windows_client::WindowsElevationClient;

#[cfg(windows)]
mod windows_client {
    //! Launches the helper that shipped beside the app, once, for one root.
    //!
    //! Everything decidable without Win32 — which path, whether that path is
    //! allowed, what the pipe is called — is computed by
    //! [`super::super::launch`] and is unit-tested on macOS. What is left here
    //! is composing the command line and calling the launcher.

    use omnispace_helper::client::pipe::{CancelSignal, ServerProcess};
    use omnispace_helper::client::{EntrySink, WalkLimits};
    use omnispace_helper::protocol::OpClass;

    use crate::error::{AppError, AppResult, ErrorCategory};
    use crate::locations::volumes::{volume_for_letter, VolumeKind};

    use super::super::capability::{elevation_unavailable, ElevationCapabilities};
    use super::super::graft::{failure_for_exit_code, map_client_error};
    use super::super::launch::{
        check_helper_path, helper_command_line, helper_path_beside, new_pipe_name, parent_dir,
        windows::{caller_identity, launch_elevated, to_long_path_name, ElevatedProcess},
        LaunchPolicy,
    };
    use super::{session_failed, ElevationClient, ElevationOutcome, ElevationSession};

    #[derive(Default)]
    pub struct WindowsElevationClient;

    impl WindowsElevationClient {
        pub fn new() -> Self {
            Self
        }

        /// `(app_dir, helper_path)` for the running binary, or the reason there
        /// is no usable pair.
        fn resolve(&self) -> Result<(String, String), String> {
            let exe = std::env::current_exe()
                .map_err(|e| format!("The running application path is unknown: {e}"))?
                .to_string_lossy()
                .into_owned();
            // `current_exe` can hand back an 8.3 short name (see
            // `to_long_path_name`), and `check_helper_path`'s own refusal of
            // that shape is a backstop, not a normaliser — it cannot tell a
            // short-named `Downloads` from a directory that is really named
            // `REPORT~1`. Normalising here, before either derived path is
            // built, is what lets a real launch from a short-named path still
            // work instead of tripping that backstop.
            let exe = to_long_path_name(&exe)?;
            let app_dir = parent_dir(&exe)
                .ok_or_else(|| "The running application has no parent directory.".to_string())?
                .to_string();
            let helper = helper_path_beside(&exe)
                .ok_or_else(|| "The running application has no parent directory.".to_string())?;
            check_helper_path(&app_dir, &helper, &policy_for(&helper))
                .map_err(|refusal| refusal.reason().to_string())?;
            if !std::path::Path::new(&helper).is_file() {
                return Err(
                    "The privileged helper is not installed beside the application.".to_string(),
                );
            }
            Ok((app_dir, helper))
        }
    }

    /// Probe only the drive the helper is actually on. Enumerating every volume
    /// can block on a stale mapped drive (issue #18), and a capability probe
    /// that hangs is worse than one that answers.
    fn policy_for(helper: &str) -> LaunchPolicy {
        let mut policy = LaunchPolicy::from_env();
        if let Some(letter) = helper.chars().next().filter(|c| c.is_ascii_alphabetic()) {
            if let Ok(Some(volume)) = volume_for_letter(letter) {
                if volume.kind != VolumeKind::Fixed {
                    policy.non_fixed_drives.push(letter.to_ascii_lowercase());
                }
            }
        }
        policy
    }

    impl ElevationClient for WindowsElevationClient {
        fn capabilities(&self) -> ElevationCapabilities {
            match self.resolve() {
                Ok((_, helper)) => ElevationCapabilities::supported_with(helper),
                Err(reason) => ElevationCapabilities::unsupported(reason),
            }
        }

        fn start_enumeration(&self, root: &str, op_class: OpClass) -> AppResult<ElevationOutcome> {
            let (_, helper) = self.resolve().map_err(elevation_unavailable)?;
            let pipe = new_pipe_name();
            let (caller_pid, caller_created) = caller_identity()?;
            // The whole of the helper's authority, decided here and never
            // revisited: one root, one class, one pipe (ADR-015 decision 6).
            // Built by the shared, tested builder so this side and
            // `omnispace_helper::args` cannot drift — they are separately
            // compiled artefacts that only meet at runtime.
            let args =
                helper_command_line(&pipe, root, op_class.as_str(), caller_pid, caller_created)
                    .map_err(|reason| {
                        AppError::new(
                            ErrorCategory::Validation,
                            "ELEVATION_ROOT_NOT_LAUNCHABLE",
                            reason,
                        )
                    })?;
            match launch_elevated(&helper, &args)? {
                Some(process) => {
                    // A fresh cancel event per session: `HelperSession::cancel`
                    // signals it to unblock a read already parked in the
                    // kernel, which terminating the process alone cannot do
                    // promptly (ADR-015's cancellation story, issue #27).
                    let cancel = CancelSignal::new().map_err(|err| {
                        session_failed(format!("could not prepare the elevated session: {err}"))
                    })?;
                    Ok(ElevationOutcome::Consented(Box::new(HelperSession {
                        process,
                        pipe_name: pipe,
                        root: root.to_string(),
                        cancel,
                    })))
                }
                None => Ok(ElevationOutcome::Declined),
            }
        }
    }

    struct HelperSession {
        process: ElevatedProcess,
        pipe_name: String,
        root: String,
        cancel: CancelSignal,
    }

    impl ElevationSession for HelperSession {
        fn run(&self, sink: &mut dyn EntrySink) -> AppResult<()> {
            // THE PID ASSERTION (ADR-015 decision 4) and the handshake happen
            // inside `enumerate_over_pipe`, in the helper crate, where they
            // are cross-compiled and clippy-clean on macOS (ADR-011) — this
            // is a straight-line call into it, not a reimplementation.
            let server = ServerProcess(self.process.raw_handle());
            let walked = omnispace_helper::client::pipe::enumerate_over_pipe(
                &self.pipe_name,
                server,
                &self.root,
                WalkLimits::default(),
                self.cancel.clone(),
                sink,
            );
            if let Err(err) = walked {
                // The helper's own exit code is a *second*, independent
                // diagnostic; a transport failure is what actually happened,
                // so it is what the user sees. The process is still reaped so
                // it never lingers past its task.
                let _ = self.process.wait();
                return Err(map_client_error(err));
            }
            let code = self.process.wait()?;
            if code == 0 {
                Ok(())
            } else {
                // The helper's exit codes are the `protocol::ErrorCode` table,
                // so a non-zero code here (the walk finished, but the process
                // then exited oddly) is still diagnosable (ADR-015
                // decision 10).
                Err(failure_for_exit_code(code))
            }
        }

        fn cancel(&self) {
            self.cancel.signal();
            self.process.terminate();
        }
    }
}

/// The real client where the mechanism exists, the refusal everywhere else.
///
/// Same shape as [`crate::operations::default_mutator`] and
/// [`crate::app_state`]'s scanner factory: the platform decision is made once,
/// here, and nothing above this line has a `cfg` in it.
pub fn default_client() -> Arc<dyn ElevationClient> {
    #[cfg(windows)]
    {
        Arc::new(WindowsElevationClient::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(UnavailableElevationClient::non_windows())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_unavailable_client_refuses_with_its_reason_rather_than_returning_nothing() {
        let client = UnavailableElevationClient::non_windows();
        let caps = client.capabilities();
        assert!(!caps.supported);
        assert_eq!(caps.reason.as_deref(), Some(NON_WINDOWS_REASON));

        let err = client
            .start_enumeration("C:\\Windows", OpClass::Enumerate)
            .expect_err("must refuse");
        assert_eq!(err.code, "ELEVATION_UNAVAILABLE");
        assert_eq!(err.details.as_deref(), Some(NON_WINDOWS_REASON));
    }

    #[cfg(not(windows))]
    #[test]
    fn the_default_client_off_windows_is_the_refusal() {
        assert!(!default_client().capabilities().supported);
    }

    #[test]
    fn the_fake_records_the_bounds_it_was_given() {
        let client = FakeElevationClient::enumerating(7);
        client
            .start_enumeration("C:\\Windows\\System32", OpClass::Enumerate)
            .unwrap();
        assert_eq!(
            client.calls(),
            vec![("C:\\Windows\\System32".to_string(), OpClass::Enumerate)]
        );
    }

    /// A trivial `EntrySink` that only counts what arrives at the root —
    /// enough to drive [`ElevationSession::run`] in a test without a real
    /// scan graft.
    #[derive(Default)]
    struct CountingSink {
        seen: u64,
    }

    impl EntrySink for CountingSink {
        fn root(&self) -> omnispace_helper::client::Dir {
            omnispace_helper::client::Dir {
                path: "C:\\x".into(),
                key: 1,
                depth: 0,
            }
        }

        fn entries(
            &mut self,
            _dir: &omnispace_helper::client::Dir,
            entries: Vec<omnispace_helper::protocol::DirEntry>,
            _truncated: bool,
        ) -> Result<Vec<omnispace_helper::client::Child>, omnispace_helper::client::SinkError>
        {
            self.seen += entries.len() as u64;
            Ok(Vec::new())
        }

        fn refused(
            &mut self,
            _dir: &omnispace_helper::client::Dir,
            _code: omnispace_helper::protocol::RefusalCode,
            _message: &str,
        ) -> Result<(), omnispace_helper::client::SinkError> {
            Ok(())
        }

        fn not_read(
            &mut self,
            _dir: &omnispace_helper::client::Dir,
            _reason: &str,
        ) -> Result<(), omnispace_helper::client::SinkError> {
            Ok(())
        }
    }

    #[test]
    fn a_consented_session_reports_what_it_enumerated() {
        let client = FakeElevationClient::enumerating(42);
        let outcome = client
            .start_enumeration("C:\\x", OpClass::Enumerate)
            .unwrap();
        let ElevationOutcome::Consented(session) = outcome else {
            panic!("expected consent");
        };
        let mut sink = CountingSink::default();
        session.run(&mut sink).unwrap();
        assert_eq!(sink.seen, 42);
        assert!(!client.was_cancelled());
        session.cancel();
        assert!(client.was_cancelled());
    }

    #[test]
    fn a_dismissed_prompt_is_an_outcome_not_an_error() {
        let client = FakeElevationClient::scripted(vec![FakeOutcome::Declined]);
        let outcome = client
            .start_enumeration("C:\\x", OpClass::Enumerate)
            .expect("declining must not be an error");
        assert!(matches!(outcome, ElevationOutcome::Declined));
    }

    #[test]
    fn a_script_is_answered_in_order_and_then_repeats() {
        let client =
            FakeElevationClient::scripted(vec![FakeOutcome::Declined, FakeOutcome::Enumerated(3)]);
        assert!(matches!(
            client
                .start_enumeration("C:\\x", OpClass::Enumerate)
                .unwrap(),
            ElevationOutcome::Declined
        ));
        for _ in 0..3 {
            assert!(matches!(
                client
                    .start_enumeration("C:\\x", OpClass::Enumerate)
                    .unwrap(),
                ElevationOutcome::Consented(_)
            ));
        }
    }

    #[test]
    fn a_failed_launch_is_an_error_with_a_reason() {
        let client =
            FakeElevationClient::scripted(vec![FakeOutcome::LaunchFailed("no helper".into())]);
        let err = client
            .start_enumeration("C:\\x", OpClass::Enumerate)
            .expect_err("must fail");
        assert_eq!(err.details.as_deref(), Some("no helper"));
    }
}
