//! Explicit resource configuration for the scan pipeline (PRD FR-1300, PR-4).
//!
//! Every bound that governs memory or concurrency is a named field here so it
//! can be surfaced in Settings and asserted in tests. Values are clamped by
//! [`ScanResourceConfig::validated`] so a corrupt/hostile settings row can never
//! disable a bound.

use serde::{Deserialize, Serialize};

/// Catalog settings key under which the user's overrides are stored.
pub const SCAN_RESOURCES_SETTING_KEY: &str = "scan.resources";

pub const MAX_CONCURRENT_SCANS_LIMIT: usize = 16;
pub const GLOBAL_WORKER_BUDGET_LIMIT: usize = 128;
pub const BATCH_SIZE_RANGE: (usize, usize) = (100, 20_000);
pub const QUEUE_CAPACITY_RANGE: (usize, usize) = (1, 64);
pub const PROGRESS_INTERVAL_MS_RANGE: (u64, u64) = (50, 5_000);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ScanResourceConfig {
    /// Maximum non-terminal scan sessions registered at once (queued + running).
    pub max_concurrent_scans: usize,
    /// Total enumeration/metadata worker permits shared by all scans.
    pub global_worker_budget: usize,
    /// Upper bound on the permits a single scan may hold.
    pub max_workers_per_scan: usize,
    /// Records per batch handed from the scanner to the writer.
    pub batch_size: usize,
    /// Batches allowed in flight between scanner and writer. Memory bound per
    /// scan is roughly `queue_capacity_batches * batch_size` records.
    pub queue_capacity_batches: usize,
    /// Minimum spacing between two progress events for one scan.
    pub progress_interval_ms: u64,
}

impl Default for ScanResourceConfig {
    fn default() -> Self {
        Self {
            max_concurrent_scans: 4,
            global_worker_budget: 8,
            max_workers_per_scan: 4,
            batch_size: 2_000,
            queue_capacity_batches: 8,
            progress_interval_ms: 250,
        }
    }
}

impl ScanResourceConfig {
    /// Clamp every field into its supported range. Never fails: bad input is
    /// pulled to the nearest safe value.
    pub fn validated(self) -> Self {
        let max_concurrent_scans = self
            .max_concurrent_scans
            .clamp(1, MAX_CONCURRENT_SCANS_LIMIT);
        let global_worker_budget = self
            .global_worker_budget
            .clamp(1, GLOBAL_WORKER_BUDGET_LIMIT);
        Self {
            max_concurrent_scans,
            global_worker_budget,
            max_workers_per_scan: self.max_workers_per_scan.clamp(1, global_worker_budget),
            batch_size: self
                .batch_size
                .clamp(BATCH_SIZE_RANGE.0, BATCH_SIZE_RANGE.1),
            queue_capacity_batches: self
                .queue_capacity_batches
                .clamp(QUEUE_CAPACITY_RANGE.0, QUEUE_CAPACITY_RANGE.1),
            progress_interval_ms: self
                .progress_interval_ms
                .clamp(PROGRESS_INTERVAL_MS_RANGE.0, PROGRESS_INTERVAL_MS_RANGE.1),
        }
    }

    /// Permits a scan asking for `requested` workers actually receives.
    pub fn workers_for(&self, requested: usize) -> usize {
        requested.clamp(1, self.max_workers_per_scan.min(self.global_worker_budget))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn default_is_already_valid() {
        let d = ScanResourceConfig::default();
        assert_eq!(d.validated(), d);
    }

    #[test]
    fn hostile_values_are_clamped() {
        let cfg = ScanResourceConfig {
            max_concurrent_scans: 0,
            global_worker_budget: 10_000,
            max_workers_per_scan: 10_000,
            batch_size: 0,
            queue_capacity_batches: usize::MAX,
            progress_interval_ms: 0,
        }
        .validated();
        assert_eq!(cfg.max_concurrent_scans, 1);
        assert_eq!(cfg.global_worker_budget, GLOBAL_WORKER_BUDGET_LIMIT);
        assert_eq!(cfg.max_workers_per_scan, GLOBAL_WORKER_BUDGET_LIMIT);
        assert_eq!(cfg.batch_size, BATCH_SIZE_RANGE.0);
        assert_eq!(cfg.queue_capacity_batches, QUEUE_CAPACITY_RANGE.1);
        assert_eq!(cfg.progress_interval_ms, PROGRESS_INTERVAL_MS_RANGE.0);
        assert_eq!(cfg.workers_for(999), GLOBAL_WORKER_BUDGET_LIMIT);
        assert_eq!(cfg.workers_for(0), 1);
    }

    #[test]
    fn deserializes_partial_json_with_defaults() {
        let cfg: ScanResourceConfig = serde_json::from_str(r#"{"batchSize": 500}"#).unwrap();
        assert_eq!(cfg.batch_size, 500);
        assert_eq!(cfg.queue_capacity_batches, 8);
    }
}
