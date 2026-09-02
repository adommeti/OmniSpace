use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TargetKind {
    LocalVolume,
    LocalFolder,
    UncPath,
    MappedDrive,
}

/// Scan depth/enrichment preset (PRD FR-205).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanProfile {
    /// Enumeration + basic size/timestamps.
    Quick,
    /// Quick + allocated size + reparse/file identity metadata.
    Standard,
    /// Standard + owner SID enrichment.
    Admin,
    /// Granular toggles chosen by the user.
    Custom,
}

/// How directory reparse points (junctions, symlinks, mount points) are
/// traversed (PRD FR-303). Default never follows potentially cyclic links.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ReparsePolicy {
    /// Detect and record, never descend.
    #[default]
    Never,
    /// Descend into volume mount points only (same machine, cycle-checked).
    MountPointsOnly,
    /// Descend into all directory links; visited identities prevent cycles.
    Always,
}

/// Coarse worker-budget preset (PRD FR-1300).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum PerformancePreset {
    Low,
    #[default]
    Balanced,
    Maximum,
}

/// Where a catalogued scan came from (PRD FR-1000: imports are offline snapshots).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum ScanSource {
    #[default]
    Local,
    Imported,
}

/// A location the user asked to scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanTarget {
    /// User-facing path (`D:\Data`, `\\server\share`).
    pub display_path: String,
    /// Long-path-safe internal representation used by the scanner.
    pub internal_path: String,
    pub target_kind: TargetKind,
    pub scan_profile: ScanProfile,
}

/// Behavioural knobs for a scan run. Bounded by the orchestrator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOptions {
    pub collect_owner: bool,
    pub collect_allocated_size: bool,
    pub collect_reparse_metadata: bool,
    pub collect_file_identity: bool,
    pub reparse_policy: ReparsePolicy,
    pub performance_preset: PerformancePreset,
    pub batch_size: usize,
    pub worker_budget: usize,
    pub exclusions: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            collect_owner: false,
            collect_allocated_size: true,
            collect_reparse_metadata: true,
            collect_file_identity: true,
            reparse_policy: ReparsePolicy::Never,
            performance_preset: PerformancePreset::Balanced,
            batch_size: 2_000,
            worker_budget: 4,
            exclusions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanPhase {
    Queued,
    Enumerating,
    Aggregating,
    Enriching,
    Finalizing,
}

/// Lifecycle state (PRD FR-202).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanState {
    Queued,
    Running,
    /// Enumeration parked by the user; worker permits have been returned to
    /// the global budget (PRD FR-202 "paused where supported").
    Paused,
    Cancelling,
    Cancelled,
    Completed,
    CompletedWithErrors,
    Failed,
    /// Filesystem changed by an operation since the scan finished.
    Stale,
}

impl ScanState {
    /// Whether the scan is holding (or waiting for) scan resources.
    pub fn is_running(self) -> bool {
        matches!(self, ScanState::Running | ScanState::Cancelling)
    }

    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ScanState::Cancelled
                | ScanState::Completed
                | ScanState::CompletedWithErrors
                | ScanState::Failed
                | ScanState::Stale
        )
    }
}

/// Bounded progress payload emitted on `scan://progress/{scanId}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub phase: ScanPhase,
    pub files_seen: u64,
    pub folders_seen: u64,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub records_committed: u64,
    pub errors: u64,
    /// Nodes visited by the owner-enrichment pass (`Enriching` phase only).
    #[serde(default)]
    pub enriched_nodes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_path: Option<String>,
}

/// Cheap, cloneable cancellation flag checked at directory and batch boundaries.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken(Arc<AtomicBool>);

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// How often a parked thread re-checks the pause/cancel flags.
const PAUSE_SLICE: Duration = Duration::from_millis(25);

#[derive(Debug, Default)]
struct PauseState {
    /// Scanner threads park while this is set. Cleared by the pipeline once it
    /// has re-acquired the scan's worker permits, never by the requester.
    parked: bool,
    /// The user asked to resume; the pipeline acts on it.
    resume_requested: bool,
}

/// Cancellation plus a pause gate, handed to every [`crate::scan::Scanner`].
///
/// Pause is cooperative and coarse on purpose: a scanner parks at a *job*
/// boundary (a fully enumerated directory, handles already closed) so a paused
/// scan holds no filesystem handle — important for SMB targets, where a server
/// may drop an idle handle. The pipeline observes the parked scanner, returns
/// the scan's worker permits to the global budget and parks its writer loop, so
/// a paused scan consumes no scan resources at all.
#[derive(Debug, Clone, Default)]
pub struct ScanControl {
    cancellation: CancellationToken,
    pause: Arc<(Mutex<PauseState>, Condvar)>,
}

impl ScanControl {
    pub fn new() -> Self {
        Self::default()
    }

    /// Wrap an existing token (keeps its cancellation state shared).
    pub fn with_cancellation(cancellation: CancellationToken) -> Self {
        Self {
            cancellation,
            pause: Arc::default(),
        }
    }

    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }

    pub fn cancel(&self) {
        self.cancellation.cancel();
        // Never leave a parked scanner behind: cancellation wins over pause.
        self.pause.1.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancellation.is_cancelled()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PauseState> {
        self.pause.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ask the scanner to park at its next job boundary.
    pub fn request_pause(&self) {
        let mut state = self.lock();
        state.parked = true;
        state.resume_requested = false;
    }

    /// Ask a paused scan to continue. Scanner threads stay parked until the
    /// pipeline calls [`ScanControl::release_pause`] (after re-acquiring permits).
    pub fn request_resume(&self) {
        let mut state = self.lock();
        state.resume_requested = true;
        drop(state);
        self.pause.1.notify_all();
    }

    /// Set by [`ScanControl::request_pause`], cleared by `release_pause`.
    pub fn is_pause_requested(&self) -> bool {
        self.lock().parked
    }

    pub fn is_resume_requested(&self) -> bool {
        self.lock().resume_requested
    }

    /// Un-park scanner threads. Called by the pipeline only.
    pub fn release_pause(&self) {
        let mut state = self.lock();
        state.parked = false;
        state.resume_requested = false;
        drop(state);
        self.pause.1.notify_all();
    }

    /// Park while a pause is in force. Returns `false` if the scan was
    /// cancelled while parked (the caller must stop).
    pub fn wait_while_paused(&self) -> bool {
        let mut state = self.lock();
        loop {
            // Both flags are read under the lock: `cancel` is stored before
            // `release_pause` clears `parked`, so a thread that sees the pause
            // lifted has already seen the cancellation and never resumes.
            if self.is_cancelled() {
                return false;
            }
            if !state.parked {
                return true;
            }
            state = self
                .pause
                .1
                .wait_timeout(state, PAUSE_SLICE)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_token_is_shared_between_clones() {
        let token = CancellationToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        token.cancel();
        assert!(clone.is_cancelled());
    }

    #[test]
    fn terminal_states() {
        assert!(ScanState::Completed.is_terminal());
        assert!(!ScanState::Running.is_terminal());
        assert!(!ScanState::Cancelling.is_terminal());
        assert!(!ScanState::Paused.is_terminal());
        assert!(
            !ScanState::Paused.is_running(),
            "a paused scan holds no permits"
        );
        assert!(ScanState::Cancelling.is_running());
    }

    #[test]
    fn pause_parks_until_released_and_cancel_always_wins() {
        let control = ScanControl::new();
        assert!(
            control.wait_while_paused(),
            "not paused: returns immediately"
        );
        control.request_pause();
        assert!(control.is_pause_requested());
        let parked = {
            let control = control.clone();
            std::thread::spawn(move || control.wait_while_paused())
        };
        std::thread::sleep(Duration::from_millis(60));
        assert!(!parked.is_finished(), "still parked");
        control.request_resume();
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !parked.is_finished(),
            "a resume request alone does not un-park: the pipeline re-acquires permits first"
        );
        control.release_pause();
        assert!(parked.join().unwrap());
        assert!(!control.is_pause_requested());

        let control = ScanControl::new();
        control.request_pause();
        let parked = {
            let control = control.clone();
            std::thread::spawn(move || control.wait_while_paused())
        };
        std::thread::sleep(Duration::from_millis(40));
        control.cancel();
        assert!(
            !parked.join().unwrap(),
            "cancellation releases parked threads"
        );
    }

    /// Regression for #70: the pipeline cancels a paused scan by calling
    /// `cancel()` and then `release_pause()`. A parked thread must report the
    /// cancellation, never a resume, whichever order its slice timeout and the
    /// pipeline's tick happen to fire in.
    #[test]
    fn cancel_before_release_is_never_observed_as_a_resume() {
        for _ in 0..100 {
            let control = ScanControl::new();
            control.request_pause();
            let parked: Vec<_> = (0..16)
                .map(|_| {
                    let control = control.clone();
                    std::thread::spawn(move || control.wait_while_paused())
                })
                .collect();
            // Line the release up with the slice expiry, like the pipeline's
            // 25 ms tick does.
            std::thread::sleep(PAUSE_SLICE);
            control.cancel();
            control.release_pause();
            for thread in parked {
                assert!(!thread.join().unwrap(), "cancel wins over release");
            }
        }
    }
}
