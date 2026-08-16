//! UI-facing scan summary and event DTOs. Mirrors `src/lib/tauri/dto/scans.ts`
//! (`ScanSummary`, `ScanEvent`); keep both in sync.

use serde::{Deserialize, Serialize};

use crate::db::CatalogScan;
use crate::domain::{
    ScanId, ScanMetadata, ScanProfile, ScanProgress, ScanSource, ScanState, TargetKind,
};
use crate::error::AppError;

use super::time::iso8601_utc;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSummary {
    pub scan_id: ScanId,
    pub display_name: String,
    pub display_path: String,
    pub target_kind: TargetKind,
    pub state: ScanState,
    pub source: ScanSource,
    pub profile: ScanProfile,
    /// ISO-8601 UTC.
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<String>,
    pub file_count: u64,
    pub folder_count: u64,
    pub logical_bytes: u64,
    /// `None` when unavailable for the target (never substituted).
    pub allocated_bytes: Option<u64>,
    pub error_count: u64,
    /// Present only while the scan is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<ScanProgress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_objects: Option<u64>,
    /// A pause was requested and the scanner has not parked yet (live only).
    #[serde(default, skip_serializing_if = "is_false")]
    pub pause_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<AppError>,
    /// Set when a file operation changed something this scan indexed: the
    /// results are still readable, they are just no longer current
    /// (PRD FR-906). ISO-8601 UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stale_at: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl ScanSummary {
    pub fn from_catalog(row: CatalogScan) -> Self {
        Self {
            scan_id: row.scan_id,
            display_name: row.display_name,
            display_path: row.display_path,
            target_kind: row.target_kind,
            state: row.state,
            source: row.source,
            profile: row.profile,
            started_at: iso8601_utc(row.started_at),
            completed_at: row.completed_at.map(iso8601_utc),
            file_count: row.file_count,
            folder_count: row.folder_count,
            logical_bytes: row.logical_bytes,
            allocated_bytes: row.allocated_bytes,
            error_count: row.error_count,
            progress: None,
            estimated_objects: None,
            pause_requested: false,
            failure: row.failure,
            stale_at: row.stale_at.map(iso8601_utc),
        }
    }
}

/// Whether `allocated_bytes` is exact for the whole scan: no file has an
/// unknown allocated size. Anything else is reported as unavailable rather
/// than a partial sum presented as a total (ARCHITECTURE.md §13).
pub fn allocated_available(meta: &ScanMetadata) -> bool {
    meta.allocated_unknown_count == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ScanEventKind {
    Progress,
    State,
}

/// Payload of `scan://progress` and `scan://state`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanEvent {
    pub kind: ScanEventKind,
    pub scan: ScanSummary,
}

impl ScanEvent {
    /// Tauri event channel name (matches `src/lib/backend/tauri.ts`).
    pub fn channel(&self) -> &'static str {
        match self.kind {
            ScanEventKind::Progress => "scan://progress",
            ScanEventKind::State => "scan://state",
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn serializes_to_the_frontend_shape() {
        let summary = ScanSummary {
            scan_id: ScanId::new("scan-1"),
            display_name: "D: Data".into(),
            display_path: "D:\\Data".into(),
            target_kind: TargetKind::LocalVolume,
            state: ScanState::Running,
            source: ScanSource::Local,
            profile: ScanProfile::Standard,
            started_at: iso8601_utc(1_786_797_296_789),
            completed_at: None,
            file_count: 1,
            folder_count: 2,
            logical_bytes: 3,
            allocated_bytes: None,
            error_count: 0,
            progress: None,
            estimated_objects: Some(10),
            pause_requested: false,
            failure: None,
            stale_at: None,
        };
        let json = serde_json::to_value(&ScanEvent {
            kind: ScanEventKind::State,
            scan: summary,
        })
        .unwrap();
        assert_eq!(json["kind"], "state");
        assert_eq!(json["scan"]["scanId"], "scan-1");
        assert_eq!(json["scan"]["startedAt"], "2026-08-15T12:34:56.789Z");
        assert_eq!(json["scan"]["allocatedBytes"], serde_json::Value::Null);
        assert_eq!(json["scan"]["estimatedObjects"], 10);
        assert!(json["scan"].get("completedAt").is_none());
        assert!(json["scan"].get("progress").is_none());
        assert!(json["scan"].get("failure").is_none());
        assert!(json["scan"].get("pauseRequested").is_none());
    }
}
