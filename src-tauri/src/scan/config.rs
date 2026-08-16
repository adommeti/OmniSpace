//! Explicit resource configuration for the scan pipeline (PRD FR-1300, PR-4).
//!
//! Every bound that governs memory or concurrency is a named field here so it
//! can be surfaced in Settings and asserted in tests. Values are clamped by
//! [`ScanResourceConfig::validated`] so a corrupt/hostile settings row can never
//! disable a bound.

use serde::{Deserialize, Serialize};

use crate::domain::TargetKind;

/// Catalog settings key under which the user's overrides are stored.
pub const SCAN_RESOURCES_SETTING_KEY: &str = "scan.resources";

pub const MAX_CONCURRENT_SCANS_LIMIT: usize = 16;
pub const MAX_REGISTERED_SCANS_LIMIT: usize = 64;
pub const GLOBAL_WORKER_BUDGET_LIMIT: usize = 128;
pub const OWNER_WORKER_BUDGET_LIMIT: usize = 32;
pub const HEARTBEAT_INTERVAL_MS_RANGE: (u64, u64) = (1_000, 60_000);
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
    /// Scans that may be registered at once, running or queued. Beyond this
    /// `start_scan` refuses instead of growing an unbounded backlog of
    /// waiting runner threads.
    pub max_registered_scans: usize,
    /// Total owner-enrichment workers shared by all scans (PRD FR-1300).
    pub owner_worker_budget: usize,
    /// Permits a single network (UNC/mapped) scan may hold. Kept below the
    /// local cap so one SMB scan cannot monopolise the metadata budget
    /// (PRD PR-5 "network friendliness").
    pub max_workers_per_network_scan: usize,
    /// Total workers all network scans may hold at once.
    pub network_worker_budget: usize,
    /// Minimum spacing between two lifecycle heartbeat writes to the catalog.
    pub heartbeat_interval_ms: u64,
    /// Consecutive network errors after which a network scan is treated as
    /// disconnected (partial results are kept).
    pub network_error_streak_limit: u64,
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
            max_registered_scans: 16,
            owner_worker_budget: 2,
            max_workers_per_network_scan: 2,
            network_worker_budget: 4,
            heartbeat_interval_ms: 5_000,
            network_error_streak_limit: 64,
        }
    }
}

impl ScanResourceConfig {
    /// Clamp every field into its supported range. Never fails: bad input is
    /// pulled to the nearest safe value.
    pub fn validated(self) -> Self {
        let global_worker_budget = self
            .global_worker_budget
            .clamp(1, GLOBAL_WORKER_BUDGET_LIMIT);
        // Every admitted scan is guaranteed one metadata worker, so the
        // concurrency cap can never exceed the total budget. Without this the
        // last admitted scan could wait for permits that are never freed.
        let max_concurrent_scans = self
            .max_concurrent_scans
            .clamp(1, MAX_CONCURRENT_SCANS_LIMIT)
            .min(global_worker_budget);
        let network_worker_budget = self.network_worker_budget.clamp(1, global_worker_budget);
        Self {
            max_concurrent_scans,
            global_worker_budget,
            max_workers_per_scan: self.max_workers_per_scan.clamp(1, global_worker_budget),
            max_registered_scans: self.max_registered_scans.clamp(
                max_concurrent_scans,
                MAX_REGISTERED_SCANS_LIMIT.max(max_concurrent_scans),
            ),
            owner_worker_budget: self.owner_worker_budget.clamp(1, OWNER_WORKER_BUDGET_LIMIT),
            max_workers_per_network_scan: self
                .max_workers_per_network_scan
                .clamp(1, network_worker_budget),
            network_worker_budget,
            heartbeat_interval_ms: self
                .heartbeat_interval_ms
                .clamp(HEARTBEAT_INTERVAL_MS_RANGE.0, HEARTBEAT_INTERVAL_MS_RANGE.1),
            network_error_streak_limit: self.network_error_streak_limit.clamp(4, 100_000),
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

    /// Permits a scan asking for `requested` workers may hold at most.
    pub fn workers_for(&self, requested: usize) -> usize {
        requested.clamp(1, self.max_workers_per_scan.min(self.global_worker_budget))
    }

    /// Per-scan cap for a target: network targets use the smaller network
    /// preset so an SMB scan cannot take the whole metadata budget.
    pub fn workers_for_target(&self, kind: TargetKind, requested: usize) -> usize {
        let cap = if is_network_target(kind) {
            self.max_workers_per_network_scan
                .min(self.max_workers_per_scan)
        } else {
            self.max_workers_per_scan
        };
        requested.clamp(1, cap.min(self.global_worker_budget).max(1))
    }
}

/// UNC paths and mapped drives are served over SMB and get the network preset.
pub fn is_network_target(kind: TargetKind) -> bool {
    matches!(kind, TargetKind::UncPath | TargetKind::MappedDrive)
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
            max_registered_scans: 0,
            owner_worker_budget: 0,
            max_workers_per_network_scan: 0,
            network_worker_budget: 0,
            heartbeat_interval_ms: 0,
            network_error_streak_limit: 0,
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
        assert_eq!(cfg.owner_worker_budget, 1);
        assert_eq!(cfg.network_worker_budget, 1);
        assert_eq!(cfg.max_workers_per_network_scan, 1);
        assert_eq!(cfg.heartbeat_interval_ms, HEARTBEAT_INTERVAL_MS_RANGE.0);
        assert_eq!(cfg.network_error_streak_limit, 4);
    }

    #[test]
    fn concurrency_never_exceeds_the_worker_budget() {
        // Otherwise the last admitted scan could wait forever for a permit.
        let cfg = ScanResourceConfig {
            max_concurrent_scans: 8,
            global_worker_budget: 3,
            ..ScanResourceConfig::default()
        }
        .validated();
        assert_eq!(cfg.max_concurrent_scans, 3);
        assert!(cfg.max_registered_scans >= cfg.max_concurrent_scans);
    }

    #[test]
    fn network_targets_get_the_smaller_preset() {
        let cfg = ScanResourceConfig {
            max_workers_per_scan: 8,
            max_workers_per_network_scan: 2,
            global_worker_budget: 16,
            network_worker_budget: 4,
            ..ScanResourceConfig::default()
        }
        .validated();
        assert_eq!(cfg.workers_for_target(TargetKind::LocalVolume, 8), 8);
        assert_eq!(cfg.workers_for_target(TargetKind::UncPath, 8), 2);
        assert_eq!(cfg.workers_for_target(TargetKind::MappedDrive, 8), 2);
        assert_eq!(cfg.workers_for_target(TargetKind::LocalFolder, 0), 1);
    }

    #[test]
    fn deserializes_partial_json_with_defaults() {
        let cfg: ScanResourceConfig = serde_json::from_str(r#"{"batchSize": 500}"#).unwrap();
        assert_eq!(cfg.batch_size, 500);
        assert_eq!(cfg.queue_capacity_batches, 8);
    }
}
