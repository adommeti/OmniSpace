//! One elevated task, as the UI sees it, plus the event seam it is reported on.
//!
//! Shaped after `operations::api`: the record the UI watches while the task runs
//! is the record it reads back afterwards, so a live view and a history view
//! cannot disagree about what happened.
//!
//! The state that matters most here is [`ElevationTaskState::Declined`]. A user
//! who dismisses the UAC prompt has not hit an error — they have answered the
//! question, and the answer was no (Win32 `ERROR_CANCELLED`, 1223; ADR-015
//! decision 1). Modelling that as a failure would put a red banner in front of a
//! deliberate choice and, worse, invite the UI to retry a prompt the user has
//! already refused. `failure` stays `None` for a declined task; there is
//! nothing to explain.

use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;

use crate::domain::ScanId;
use crate::error::AppError;

/// Channel every state change is emitted on. There is one channel, not the
/// progress/state pair `operations` uses: a build whose only verb is
/// `EnumerateDir` has no per-item progress to throttle (ADR-015 decision 5).
pub const ELEVATION_STATE_CHANNEL: &str = "elevation://state";

/// Lifecycle of one elevation.
///
/// `requesting` is the window in which the UAC prompt is on screen and the app
/// is blocked on the user; it is a real state rather than an implementation
/// detail because it is the only one the user can act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ElevationTaskState {
    /// The prompt has been raised and the user has not answered yet.
    Requesting,
    /// Consent given; the helper is running.
    Running,
    /// The helper finished and exited.
    Completed,
    /// The user dismissed the prompt. A normal outcome.
    Declined,
    /// The user stopped a running task. A normal outcome, like `Declined`,
    /// and the same wire name every other cancellable thing in the app uses.
    Cancelled,
    /// The launch or the session failed; see `failure`.
    Failed,
}

impl ElevationTaskState {
    /// Whether no further transition is possible.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Declined | Self::Cancelled | Self::Failed
        )
    }
}

/// One elevated task. `Serialize` only — it travels outward, and nothing in the
/// webview may hand one back and have it believed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ElevationTask {
    pub task_id: String,
    /// The scan whose denied paths this elevation exists to fill in.
    pub scan_id: ScanId,
    /// The single root this elevation was authorised for. A second root needs a
    /// second prompt (ADR-015 decision 6).
    pub root: String,
    pub state: ElevationTaskState,
    /// Unix milliseconds, matching `CatalogOperation`.
    pub started_at: i64,
    pub completed_at: Option<i64>,
    /// Directory entries the elevated session enumerated.
    pub entries_seen: u64,
    /// Set for [`ElevationTaskState::Failed`], and also — as the *only*
    /// failure, never the session's own — for
    /// [`ElevationTaskState::Cancelled`] when re-finalizing the scan after
    /// the cancellation itself failed ([`ElevationTask::cancelled`]). A
    /// declined prompt leaves this `None`: nothing ran that could fail
    /// during wrap-up.
    ///
    /// Serialised as explicit `null` rather than omitted — the frontend types
    /// it as `AppError | null`, and an absent key would read as `undefined`
    /// there and quietly fail a `!== null` test. Same contract as
    /// `capacityBytes` in `locations::volumes`.
    pub failure: Option<AppError>,
}

impl ElevationTask {
    /// A task at the moment the prompt goes up.
    pub fn requesting(
        task_id: impl Into<String>,
        scan_id: ScanId,
        root: impl Into<String>,
        started_at: i64,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            scan_id,
            root: root.into(),
            state: ElevationTaskState::Requesting,
            started_at,
            completed_at: None,
            entries_seen: 0,
            failure: None,
        }
    }

    pub fn running(&mut self) {
        self.state = ElevationTaskState::Running;
    }

    pub fn completed(&mut self, entries_seen: u64, now_ms: i64) {
        self.state = ElevationTaskState::Completed;
        self.entries_seen = entries_seen;
        self.completed_at = Some(now_ms);
    }

    /// The user said no. Not a failure, and it carries none.
    pub fn declined(&mut self, now_ms: i64) {
        self.state = ElevationTaskState::Declined;
        self.completed_at = Some(now_ms);
        self.failure = None;
    }

    /// The user stopped it. Whatever the OS made of the helper being
    /// terminated is not the story; the stop is, so the session's own error
    /// (if the OS gave the terminated session one) is never kept here.
    ///
    /// `finish_failure` is a different thing: a failure re-finalizing the
    /// scan *after* the cancellation, which happens regardless of how the
    /// session ended (issue #27 — rows already written must still get their
    /// aggregates rebuilt, and a failure doing that must not vanish). The
    /// task still reads as cancelled either way; `finish_failure` is the one
    /// case this state's `failure` carries something, precisely because
    /// nowhere else in the cancelled path could say so.
    pub fn cancelled(&mut self, finish_failure: Option<AppError>, now_ms: i64) {
        self.state = ElevationTaskState::Cancelled;
        self.completed_at = Some(now_ms);
        self.failure = finish_failure;
    }

    pub fn failed(&mut self, failure: AppError, now_ms: i64) {
        self.state = ElevationTaskState::Failed;
        self.completed_at = Some(now_ms);
        self.failure = Some(failure);
    }

    /// Record how much the elevated session enumerated before this task
    /// ended here. Call before [`ElevationTask::failed`] or
    /// [`ElevationTask::cancelled`], neither of which takes a count itself —
    /// [`ElevationTask::completed`] already does, and a declined prompt never
    /// ran anything to count. A session that fails or is cancelled can still
    /// have written real rows (issue #27: scan errors, and any entries seen
    /// before the failure, are preserved rather than discarded with the
    /// task).
    pub fn record_entries(&mut self, entries_seen: u64) {
        self.entries_seen = entries_seen;
    }
}

/// A state change on [`ELEVATION_STATE_CHANNEL`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ElevationEvent {
    pub task: ElevationTask,
}

impl ElevationEvent {
    pub fn new(task: ElevationTask) -> Self {
        Self { task }
    }

    pub fn channel(&self) -> &'static str {
        ELEVATION_STATE_CHANNEL
    }
}

pub trait ElevationEventSink: Send + Sync {
    fn emit(&self, event: ElevationEvent);
}

/// Discards events. Used by tests and headless tools.
pub struct NoopElevationEvents;

impl ElevationEventSink for NoopElevationEvents {
    fn emit(&self, _event: ElevationEvent) {}
}

/// Collects events for assertions.
#[derive(Default)]
pub struct CollectingElevationEvents {
    events: Mutex<Vec<ElevationEvent>>,
}

impl CollectingElevationEvents {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn events(&self) -> Vec<ElevationEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The state sequence observed, which is what a lifecycle assertion cares
    /// about.
    pub fn states(&self) -> Vec<ElevationTaskState> {
        self.events().into_iter().map(|e| e.task.state).collect()
    }
}

impl ElevationEventSink for CollectingElevationEvents {
    fn emit(&self, event: ElevationEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn task() -> ElevationTask {
        ElevationTask::requesting("el-1", ScanId::new("scan-1"), "C:\\Windows", 1_000)
    }

    #[test]
    fn a_new_task_is_requesting_and_has_finished_nothing() {
        let task = task();
        assert_eq!(task.state, ElevationTaskState::Requesting);
        assert_eq!(task.completed_at, None);
        assert_eq!(task.entries_seen, 0);
        assert_eq!(task.failure, None);
        assert!(!task.state.is_terminal());
    }

    /// The rule this whole module exists to hold: a dismissed prompt is a
    /// normal outcome and carries no error (ADR-015 decision 1).
    #[test]
    fn declining_is_terminal_and_carries_no_failure() {
        let mut task = task();
        task.failed(AppError::internal("X", "boom"), 1_500);
        task.declined(2_000);
        assert_eq!(task.state, ElevationTaskState::Declined);
        assert_eq!(
            task.failure, None,
            "a declined task must not report a failure"
        );
        assert_eq!(task.completed_at, Some(2_000));
        assert!(task.state.is_terminal());
    }

    /// Stopping a running task is the user's choice, like declining: a distinct
    /// terminal state with nothing to explain, not a failure with a special
    /// error code every consumer has to inspect (issue #30).
    #[test]
    fn cancelling_is_terminal_and_carries_no_failure() {
        let mut task = task();
        task.running();
        task.cancelled(None, 2_500);
        assert_eq!(task.state, ElevationTaskState::Cancelled);
        assert_eq!(task.failure, None, "a cancelled task is not a failed one");
        assert_eq!(task.completed_at, Some(2_500));
        assert!(task.state.is_terminal());
    }

    /// Issue #27: a failure re-finalizing the scan after a cancellation must
    /// not vanish just because the task itself still reads as cancelled —
    /// `failure` is the only place left for it to land.
    #[test]
    fn a_cancelled_task_still_carries_a_finalize_failure() {
        let mut task = task();
        task.running();
        let finish_err = AppError::internal("SCAN_FINALIZE_FAILED", "could not rebuild totals");
        task.cancelled(Some(finish_err.clone()), 2_500);
        assert_eq!(
            task.state,
            ElevationTaskState::Cancelled,
            "the cancellation is still what happened"
        );
        assert_eq!(
            task.failure,
            Some(finish_err),
            "the finalize failure must not be lost"
        );
        assert_eq!(task.completed_at, Some(2_500));
    }

    #[test]
    fn completing_records_what_was_enumerated() {
        let mut task = task();
        task.running();
        assert_eq!(task.state, ElevationTaskState::Running);
        assert!(!task.state.is_terminal());
        task.completed(12, 3_000);
        assert_eq!(task.state, ElevationTaskState::Completed);
        assert_eq!(task.entries_seen, 12);
        assert_eq!(task.completed_at, Some(3_000));
    }

    #[test]
    fn record_entries_is_visible_on_a_subsequent_failure_or_cancellation() {
        let mut failed = task();
        failed.running();
        failed.record_entries(7);
        failed.failed(AppError::internal("X", "boom"), 1_000);
        assert_eq!(failed.entries_seen, 7);

        let mut cancelled = task();
        cancelled.running();
        cancelled.record_entries(3);
        cancelled.cancelled(None, 1_000);
        assert_eq!(cancelled.entries_seen, 3);
    }

    #[test]
    fn failing_keeps_the_reason() {
        let mut task = task();
        task.failed(AppError::internal("ELEVATION_X", "boom"), 4_000);
        assert_eq!(task.state, ElevationTaskState::Failed);
        assert_eq!(
            task.failure.as_ref().map(|f| f.code.as_str()),
            Some("ELEVATION_X")
        );
        assert!(task.state.is_terminal());
    }

    #[test]
    fn state_changes_go_to_one_channel() {
        assert_eq!(ElevationEvent::new(task()).channel(), "elevation://state");
    }

    /// Every optional field is present and `null`, never absent: the frontend
    /// DTO types them as `T | null`, and a missing key reads as `undefined`
    /// there, which is not the same value.
    #[test]
    fn the_wire_shape_is_camel_case_with_nullable_fields_always_present() {
        let json = serde_json::to_value(task()).expect("serialise");
        assert_eq!(json["taskId"], "el-1");
        assert_eq!(json["scanId"], "scan-1");
        assert_eq!(json["root"], "C:\\Windows");
        assert_eq!(json["state"], "requesting");
        assert_eq!(json["startedAt"], 1_000);
        assert_eq!(json["entriesSeen"], 0);
        assert_eq!(json["completedAt"], serde_json::Value::Null);
        assert_eq!(json["failure"], serde_json::Value::Null);
    }

    #[test]
    fn a_failed_task_carries_the_error_on_the_wire() {
        let mut task = task();
        task.failed(AppError::internal("ELEVATION_X", "boom"), 5);
        let json = serde_json::to_value(&task).expect("serialise");
        assert_eq!(json["failure"]["code"], "ELEVATION_X");
        assert_eq!(json["state"], "failed");
    }

    #[test]
    fn every_state_has_a_stable_wire_name() {
        let names = [
            (ElevationTaskState::Requesting, "requesting"),
            (ElevationTaskState::Running, "running"),
            (ElevationTaskState::Completed, "completed"),
            (ElevationTaskState::Declined, "declined"),
            (ElevationTaskState::Cancelled, "cancelled"),
            (ElevationTaskState::Failed, "failed"),
        ];
        for (state, expected) in names {
            assert_eq!(
                serde_json::to_string(&state).expect("serialise"),
                format!("\"{expected}\"")
            );
        }
    }

    #[test]
    fn the_collecting_sink_preserves_order() {
        let sink = CollectingElevationEvents::new();
        let mut task = task();
        sink.emit(ElevationEvent::new(task.clone()));
        task.running();
        sink.emit(ElevationEvent::new(task.clone()));
        task.completed(1, 9);
        sink.emit(ElevationEvent::new(task));
        assert_eq!(
            sink.states(),
            vec![
                ElevationTaskState::Requesting,
                ElevationTaskState::Running,
                ElevationTaskState::Completed
            ]
        );
    }
}
