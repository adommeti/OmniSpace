//! Non-secret runtime information for the UI and diagnostics export
//! (PRD FR-1400). Nothing here reads file contents or secrets: it is versions,
//! counters, worker budgets and throughput.
//!
//! Two audiences, and they are not the same:
//!
//! * **This module** answers `get_scan_diagnostics` for the diagnostics screen
//!   and the active-scan dashboard. That is the user looking at their own
//!   machine, so it is unredacted -- paths included -- exactly as ADR-014
//!   decision 5 expects.
//! * [`export`] builds the *bundle*, an artifact that leaves the machine.
//!   There, paths are opt-in and tokenised by default ([`redact`]).
//!
//! Redaction therefore applies to the exported file only; nothing in this
//! module changes what the screen shows.

use serde::{Deserialize, Serialize};

use crate::scan::{ResourceSnapshot, ScanManager, ScanSessionSnapshot};

pub mod export;
pub mod redact;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Platform {
    Windows,
    Macos,
    Linux,
    Other,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Other
        }
    }
}

/// Mirrors `AppInfo` in `src/lib/tauri/dto/app.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub platform: Platform,
    pub debug_build: bool,
    /// The production scanner is Windows-only.
    pub scanner_available: bool,
}

pub fn app_info() -> AppInfo {
    let platform = Platform::current();
    AppInfo {
        name: "OmniSpace AI".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform,
        debug_build: cfg!(debug_assertions),
        scanner_available: matches!(platform, Platform::Windows),
    }
}

/// Aggregate scan-engine health, shown by the active-scan dashboard and
/// included in the diagnostics export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanDiagnostics {
    pub app: AppInfo,
    /// ISO-8601 UTC.
    pub generated_at: String,
    pub resources: ResourceSnapshot,
    /// One entry per live session (queued, running, paused or just finished).
    pub sessions: Vec<ScanSessionSnapshot>,
    pub running_scans: usize,
    pub queued_scans: usize,
    pub paused_scans: usize,
    /// Sum of the live per-scan rates.
    pub records_per_second: f64,
    pub bytes_per_second: f64,
    /// Deepest queue occupancy and total backpressure waits across sessions.
    pub peak_queue_depth: usize,
    pub backpressure_waits: u64,
}

/// Build the diagnostics payload from live sessions. Bounded by the number of
/// registered scans (`max_registered_scans`).
pub fn scan_diagnostics(manager: &ScanManager, now_ms: i64) -> ScanDiagnostics {
    use crate::domain::ScanState;

    let sessions = manager.list_sessions();
    let mut diagnostics = ScanDiagnostics {
        app: app_info(),
        generated_at: crate::scan::time::iso8601_utc(now_ms),
        resources: manager.resources(),
        running_scans: 0,
        queued_scans: 0,
        paused_scans: 0,
        records_per_second: 0.0,
        bytes_per_second: 0.0,
        peak_queue_depth: 0,
        backpressure_waits: 0,
        sessions,
    };
    for session in &diagnostics.sessions {
        match session.state {
            ScanState::Running | ScanState::Cancelling => {
                diagnostics.running_scans += 1;
                diagnostics.records_per_second += session.records_per_second;
                diagnostics.bytes_per_second += session.bytes_per_second;
            }
            ScanState::Queued => diagnostics.queued_scans += 1,
            ScanState::Paused => diagnostics.paused_scans += 1,
            _ => {}
        }
        diagnostics.peak_queue_depth = diagnostics
            .peak_queue_depth
            .max(session.metrics.peak_queue_depth);
        diagnostics.backpressure_waits += session.metrics.backpressure_waits;
    }
    diagnostics
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn app_info_matches_frontend_contract() {
        let json = serde_json::to_value(app_info()).unwrap();
        for key in [
            "name",
            "version",
            "platform",
            "debugBuild",
            "scannerAvailable",
        ] {
            assert!(json.get(key).is_some(), "missing {key}");
        }
        assert_eq!(json["scannerAvailable"], cfg!(target_os = "windows"));
    }

    #[test]
    fn scan_diagnostics_expose_budgets_without_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(tmp.path().join("OmniSpace")).unwrap();
        let diagnostics = scan_diagnostics(&state.scans, 1_786_797_296_789);
        assert_eq!(diagnostics.sessions.len(), 0);
        assert_eq!(diagnostics.running_scans, 0);
        assert_eq!(
            diagnostics.resources.metadata_workers.capacity,
            state.scans.config().global_worker_budget
        );
        let json = serde_json::to_string(&diagnostics).unwrap();
        assert!(json.contains("metadataWorkers"));
        for secret in ["password", "token", "apiKey", "secret"] {
            assert!(!json.contains(secret), "diagnostics leaked {secret}");
        }
    }
}
