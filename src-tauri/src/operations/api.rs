//! DTOs and the event seam for file operations.
//!
//! The wire types are the journal types: what the UI shows while an operation
//! runs is the same record it reads back afterwards, so a progress view and a
//! history view can never disagree.

use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::db::{CatalogOperation, CatalogOperationItem};
use crate::domain::OperationId;

use super::plan::{OperationPlan, OperationPreview};

/// One operation as the UI sees it: the journal row, plus whether the service
/// still holds a live session for it.
pub type OperationRecord = CatalogOperation;
/// One item as the UI sees it.
pub type OperationItemRecord = CatalogOperationItem;

/// What this build can actually do, so the UI hides what it cannot offer
/// rather than presenting an action that always fails (PRD FR-905).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationCapabilities {
    /// A Recycle Bin exists on this platform. Per-path support is still
    /// checked at execution time; a network path never has one.
    pub recycle_bin: bool,
    /// Which mutation backend is in use (`shell` on Windows, `std` elsewhere).
    pub backend: String,
    pub max_items: u64,
    /// Suggested quarantine root for the destination picker, when the caller
    /// asked about a specific target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_quarantine_root: Option<String>,
}

/// A previewed plan the user has not confirmed yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewOperationRequest {
    pub plan: OperationPlan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationEventKind {
    Progress,
    State,
}

/// Bounded, throttled notification about one operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationEvent {
    pub kind: OperationEventKind,
    pub operation: OperationRecord,
}

impl OperationEvent {
    /// Two channels so a UI can subscribe to lifecycle changes without also
    /// paying for progress ticks.
    pub fn channel(&self) -> &'static str {
        match self.kind {
            OperationEventKind::Progress => "operations://progress",
            OperationEventKind::State => "operations://state",
        }
    }
}

pub trait OperationEventSink: Send + Sync {
    fn emit(&self, event: OperationEvent);
}

/// Discards events. Used by tests and headless tools.
pub struct NoopOperationEvents;

impl OperationEventSink for NoopOperationEvents {
    fn emit(&self, _event: OperationEvent) {}
}

/// Collects events for assertions.
#[derive(Default)]
pub struct CollectingOperationEvents {
    events: Mutex<Vec<OperationEvent>>,
}

impl CollectingOperationEvents {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn events(&self) -> Vec<OperationEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn for_operation(&self, operation_id: &OperationId) -> Vec<OperationEvent> {
        self.events()
            .into_iter()
            .filter(|e| e.operation.operation_id == *operation_id)
            .collect()
    }
}

impl OperationEventSink for CollectingOperationEvents {
    fn emit(&self, event: OperationEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

/// The preview plus the id the caller passes back to `execute`.
pub type PreviewResponse = OperationPreview;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn events_are_routed_to_their_own_channels() {
        let record = |kind| OperationEvent {
            kind,
            operation: crate::operations::tests_support::sample_record(),
        };
        assert_eq!(
            record(OperationEventKind::Progress).channel(),
            "operations://progress"
        );
        assert_eq!(
            record(OperationEventKind::State).channel(),
            "operations://state"
        );
    }
}
