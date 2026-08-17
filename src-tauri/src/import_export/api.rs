//! DTOs and the event seam for `.omniscan` import/export and CSV/XLSX report
//! exports (Phase 11 interface contract). Mirrors `operations::api`'s shape:
//! request/response DTOs the Tauri layer moves verbatim, plus an event enum
//! with a `channel()` so the job manager (`service.rs`) can emit progress and
//! lifecycle transitions without knowing who is listening.
//!
//! `report::mod` imports [`ReportDataset`], [`ReportScope`] and [`SizeMode`]
//! from this module by name -- do not rename or move them.

use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::domain::ScanId;
use crate::query::{NodeFilter, SortSpec};

// ---------------------------------------------------------------------------
// Package export / import
// ---------------------------------------------------------------------------

/// Request for `export_scan`: a full `.omniscan` package for one scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportScanRequest {
    pub scan_id: ScanId,
    pub include_summary: bool,
}

/// Result of a completed export. Commands that trigger a native "save"
/// dialog return `None` instead of this when the user dismisses it -- that
/// is a normal outcome, not an error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportOutcome {
    /// Where the file actually landed.
    pub path: String,
    pub bytes: u64,
}

/// Result of a completed `.omniscan` import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportOutcome {
    /// Freshly minted LOCAL id; never the source package's own `scanId`.
    pub scan_id: ScanId,
    pub display_name: String,
    /// Path of the `.omniscan` file that was imported.
    pub source_package: String,
    /// `manifest.scanId` -- provenance only, never used as a path.
    pub original_scan_id: String,
    pub exported_at: String,
    pub root_display_path: String,
    pub file_count: u64,
    pub logical_bytes: u64,
    /// The manifest's recorded state was not a completed scan state.
    pub partial: bool,
}

// ---------------------------------------------------------------------------
// Report exports
// ---------------------------------------------------------------------------

/// Which query-service view a report export renders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReportDataset {
    Files,
    Extensions,
    Ages,
    Owners,
    Errors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SizeMode {
    Logical,
    Allocated,
}

/// What a CSV/XLSX export renders: the same filter/sort/scope the workspace
/// grid already sends to `search_nodes`, so an exported "current view" is the
/// current view by construction (ADR-012 decision 8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportScope {
    pub scan_id: ScanId,
    pub dataset: ReportDataset,
    pub filter: NodeFilter,
    pub sort: SortSpec,
    pub size_mode: SizeMode,
    /// Human-readable path of the current scope, for the disclosure block.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_label: Option<String>,
    /// Human-readable active filters, rendered by the UI (e.g. "extension: jpg, mp4").
    pub filter_labels: Vec<String>,
    /// Unix milliseconds; determinism for the age dataset.
    pub now_ms: i64,
    /// Owners dataset staleness threshold, in days.
    pub stale_after_days: u32,
}

/// Request for `export_csv` / `export_xlsx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportReportRequest {
    pub scope: ReportScope,
}

// ---------------------------------------------------------------------------
// Events -- mirrors `operations::api`'s channel-per-kind shape
// ---------------------------------------------------------------------------

/// Which import/export operation a progress event belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobKind {
    ExportPackage,
    ImportPackage,
    ExportReport,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobPhase {
    Preparing,
    Writing,
    Validating,
    Installing,
    Finalizing,
    Done,
    Failed,
    Cancelled,
}

/// Payload of both `importExport://progress` (throttled) and
/// `importExport://state` (unthrottled, every phase transition) channels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportExportProgress {
    pub job_id: String,
    pub kind: JobKind,
    pub phase: JobPhase,
    pub processed: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub bytes: u64,
}

/// A bounded, routed notification about one job. The wire payload is always
/// the bare [`ImportExportProgress`] -- `channel()` is how the state/progress
/// split reaches the frontend, not an envelope field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportExportEvent {
    Progress(ImportExportProgress),
    State(ImportExportProgress),
}

impl ImportExportEvent {
    /// Two channels so a UI can subscribe to lifecycle changes without also
    /// paying for progress ticks.
    pub fn channel(&self) -> &'static str {
        match self {
            ImportExportEvent::Progress(_) => "importExport://progress",
            ImportExportEvent::State(_) => "importExport://state",
        }
    }

    pub fn progress(&self) -> &ImportExportProgress {
        match self {
            ImportExportEvent::Progress(p) | ImportExportEvent::State(p) => p,
        }
    }
}

pub trait ImportExportEventSink: Send + Sync {
    fn emit(&self, event: ImportExportEvent);
}

/// Discards events. Used by tests and headless tools.
pub struct NoopImportExportEvents;

impl ImportExportEventSink for NoopImportExportEvents {
    fn emit(&self, _event: ImportExportEvent) {}
}

/// Collects events for assertions.
#[derive(Default)]
pub struct CollectingImportExportEvents {
    events: Mutex<Vec<ImportExportEvent>>,
}

impl CollectingImportExportEvents {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn events(&self) -> Vec<ImportExportEvent> {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn for_job(&self, job_id: &str) -> Vec<ImportExportEvent> {
        self.events()
            .into_iter()
            .filter(|e| e.progress().job_id == job_id)
            .collect()
    }
}

impl ImportExportEventSink for CollectingImportExportEvents {
    fn emit(&self, event: ImportExportEvent) {
        self.events
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sample(kind: JobKind, phase: JobPhase) -> ImportExportProgress {
        ImportExportProgress {
            job_id: "job-1".to_string(),
            kind,
            phase,
            processed: 0,
            total: None,
            bytes: 0,
        }
    }

    #[test]
    fn events_are_routed_to_their_own_channels() {
        let progress =
            ImportExportEvent::Progress(sample(JobKind::ExportPackage, JobPhase::Writing));
        let state = ImportExportEvent::State(sample(JobKind::ImportPackage, JobPhase::Done));
        assert_eq!(progress.channel(), "importExport://progress");
        assert_eq!(state.channel(), "importExport://state");
    }

    #[test]
    fn collecting_sink_filters_by_job_id() {
        let sink = CollectingImportExportEvents::new();
        sink.emit(ImportExportEvent::State(sample(
            JobKind::ExportReport,
            JobPhase::Preparing,
        )));
        let mut other = sample(JobKind::ExportReport, JobPhase::Done);
        other.job_id = "job-2".to_string();
        sink.emit(ImportExportEvent::State(other));

        assert_eq!(sink.events().len(), 2);
        assert_eq!(sink.for_job("job-1").len(), 1);
        assert_eq!(sink.for_job("job-2").len(), 1);
        assert!(sink.for_job("missing").is_empty());
    }

    #[test]
    fn dtos_round_trip_camel_case_json() {
        let outcome = ExportOutcome {
            path: "C:\\scan.omniscan".to_string(),
            bytes: 42,
        };
        let json = serde_json::to_value(&outcome).unwrap();
        assert_eq!(json["path"], "C:\\scan.omniscan");
        assert_eq!(json["bytes"], 42);

        let progress = sample(JobKind::ExportPackage, JobPhase::Writing);
        let json = serde_json::to_value(&progress).unwrap();
        assert_eq!(json["jobId"], "job-1");
        assert_eq!(json["kind"], "exportPackage");
        assert_eq!(json["phase"], "writing");
        assert!(json.get("total").is_none());
    }
}
