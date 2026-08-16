//! DTOs for the `duplicates` command family. Mirrors
//! `src/lib/tauri/dto/duplicates.ts`; keep both in sync.

use serde::{Deserialize, Serialize};

use crate::db::CatalogDuplicateRun;
use crate::domain::{
    DuplicateFailureKind, DuplicatePhase, DuplicateProgress, DuplicateRunId, NodeId, ScanId,
};

use super::config::DuplicateRunConfig;

/// A confirmed group: files whose contents were proven identical.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroupEntry {
    pub group_id: i64,
    /// Hex SHA-256 of the file contents.
    pub content_hash: String,
    /// Logical size of every member.
    pub size: u64,
    pub member_count: u64,
    /// `size * member_count`.
    pub total_bytes: u64,
    /// `size * (member_count - 1)`: what keeping one copy would free. The UI
    /// must present this as *recoverable*, never as "safe to delete".
    pub redundant_bytes: u64,
    /// True when stage D compared the members byte for byte.
    pub verified: bool,
}

/// One member of a group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateFileEntry {
    pub group_id: i64,
    pub scan_id: ScanId,
    pub node_id: NodeId,
    pub display_path: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_sid: Option<String>,
}

/// A candidate that never reached a group, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateFailureEntry {
    pub scan_id: ScanId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<NodeId>,
    pub display_path: String,
    pub kind: DuplicateFailureKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_code: Option<i32>,
    pub message: String,
}

/// Catalog row plus whatever the live session knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateRunSummary {
    #[serde(flatten)]
    pub run: CatalogDuplicateRun,
    /// Present only while the run is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<DuplicatePhase>,
}

impl DuplicateRunSummary {
    pub fn from_catalog(run: CatalogDuplicateRun) -> Self {
        Self { run, phase: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartDuplicateRunRequest {
    pub config: DuplicateRunConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DuplicateEventKind {
    Progress,
    State,
}

/// Payload of `duplicates://progress` and `duplicates://state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateEvent {
    pub kind: DuplicateEventKind,
    pub run_id: DuplicateRunId,
    pub summary: DuplicateRunSummary,
}

impl DuplicateEvent {
    pub fn channel(&self) -> &'static str {
        match self.kind {
            DuplicateEventKind::Progress => "duplicates://progress",
            DuplicateEventKind::State => "duplicates://state",
        }
    }
}

/// Receives duplicate-run events. The Tauri sink forwards them to the webview;
/// tests collect them.
pub trait DuplicateEventSink: Send + Sync {
    fn emit(&self, event: DuplicateEvent);
}

/// Discards everything. Used by headless state and tools.
#[derive(Debug, Default)]
pub struct NoopDuplicateEvents;

impl DuplicateEventSink for NoopDuplicateEvents {
    fn emit(&self, _event: DuplicateEvent) {}
}

/// Collects events for assertions.
#[derive(Debug, Default)]
pub struct CollectingDuplicateEvents(std::sync::Mutex<Vec<DuplicateEvent>>);

impl CollectingDuplicateEvents {
    pub fn events(&self) -> Vec<DuplicateEvent> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl DuplicateEventSink for CollectingDuplicateEvents {
    fn emit(&self, event: DuplicateEvent) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event);
    }
}

/// Live counters plus the stage they were observed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateSessionSnapshot {
    pub phase: DuplicatePhase,
    #[serde(flatten)]
    pub progress: DuplicateProgress,
    /// Readers this run was granted.
    pub workers: usize,
}
