//! Global resource manager shared by every scan (ARCHITECTURE.md §7,
//! PRD FR-201/PR-4/PR-5).
//!
//! Four independent budgets:
//!
//! * **admission** — how many scans may run at once. A scan that cannot be
//!   admitted stays `Queued` and holds no other resource.
//! * **metadata** — total enumeration workers across all scans.
//! * **network** — enumeration workers spent on SMB targets, so one share
//!   scan cannot use the whole metadata budget.
//! * **owner** — SID-resolution workers of the enrichment pass.
//!
//! Fairness rule: a scan is guaranteed exactly one metadata worker (the config
//! validator keeps `max_concurrent_scans <= global_worker_budget`), and may
//! take more only while enough permits stay free for every scan slot that is
//! still empty. A large SMB scan therefore never starves a local scan started
//! later — the worst case is that the newcomer runs single-worker.
//!
//! Permits are RAII: a paused scan drops its whole [`WorkerGrant`], releasing
//! both its concurrency slot and its workers, and re-acquires on resume.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::domain::{ScanControl, TargetKind};

use super::budget::{AcquireError, Permit, WorkerBudget};
use super::config::{is_network_target, ScanResourceConfig};

/// Worker permits held by one running scan. Dropping it returns everything.
#[derive(Debug)]
pub struct WorkerGrant {
    /// Concurrency slot; dropped last, but order does not matter for a semaphore.
    _admission: Permit,
    _metadata: Permit,
    _metadata_extra: Option<Permit>,
    _network: Option<Permit>,
    _network_extra: Option<Permit>,
    workers: usize,
    network: bool,
}

impl WorkerGrant {
    /// Enumeration workers this scan may run.
    pub fn workers(&self) -> usize {
        self.workers
    }

    pub fn is_network(&self) -> bool {
        self.network
    }
}

/// Owner-enrichment permits (separate budget from enumeration).
#[derive(Debug)]
pub struct OwnerGrant {
    _base: Permit,
    _extra: Option<Permit>,
    workers: usize,
}

impl OwnerGrant {
    pub fn workers(&self) -> usize {
        self.workers
    }
}

/// Non-secret view of the global budgets, surfaced in diagnostics and in the
/// active-scan dashboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetSnapshot {
    pub capacity: usize,
    pub in_use: usize,
    pub available: usize,
    /// Times a caller had to wait for this budget since start-up.
    pub waits: u64,
}

/// Everything the UI needs to explain "why is my scan only using one worker".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceSnapshot {
    pub admission: BudgetSnapshot,
    pub metadata_workers: BudgetSnapshot,
    pub network_workers: BudgetSnapshot,
    pub owner_workers: BudgetSnapshot,
    pub max_workers_per_scan: usize,
    pub max_workers_per_network_scan: usize,
    pub max_registered_scans: usize,
    pub batch_size: usize,
    pub queue_capacity_batches: usize,
}

/// Shared owner of the global budgets.
#[derive(Debug)]
pub struct ScanGovernor {
    config: ScanResourceConfig,
    admission: WorkerBudget,
    metadata: WorkerBudget,
    network: WorkerBudget,
    owner: WorkerBudget,
    admission_waits: AtomicU64,
    metadata_waits: AtomicU64,
    network_waits: AtomicU64,
    owner_waits: AtomicU64,
}

impl ScanGovernor {
    pub fn new(config: ScanResourceConfig) -> Self {
        let config = config.validated();
        Self {
            admission: WorkerBudget::new(config.max_concurrent_scans),
            metadata: WorkerBudget::new(config.global_worker_budget),
            network: WorkerBudget::new(config.network_worker_budget),
            owner: WorkerBudget::new(config.owner_worker_budget),
            admission_waits: AtomicU64::new(0),
            metadata_waits: AtomicU64::new(0),
            network_waits: AtomicU64::new(0),
            owner_waits: AtomicU64::new(0),
            config,
        }
    }

    pub fn config(&self) -> &ScanResourceConfig {
        &self.config
    }

    /// Scans currently holding a concurrency slot.
    pub fn running_scans(&self) -> usize {
        self.admission.capacity() - self.admission.available()
    }

    /// Enumeration workers currently handed out.
    pub fn metadata_workers_in_use(&self) -> usize {
        self.metadata.capacity() - self.metadata.available()
    }

    /// Acquire a concurrency slot and enumeration workers for one scan.
    ///
    /// Blocks while the machine is at its scan limit (the caller reports
    /// `Queued` in the meantime) and returns `Err` if the scan is cancelled
    /// while waiting.
    pub fn grant(
        &self,
        kind: TargetKind,
        requested: usize,
        control: &ScanControl,
    ) -> Result<WorkerGrant, AcquireError> {
        let cancellation = control.cancellation();
        if self.admission.try_acquire(1).is_none() {
            self.admission_waits.fetch_add(1, Ordering::Relaxed);
        }
        let admission = self.admission.acquire(1, cancellation)?;
        let desired = self.config.workers_for_target(kind, requested);

        // Network scans additionally spend from the (smaller) network budget,
        // taken first so no metadata permit is held while waiting for SMB
        // capacity. The enumeration worker count is the smaller allowance; a
        // scan that then wins fewer metadata permits holds at most one surplus
        // network permit until it finishes.
        let network_permit = if is_network_target(kind) {
            if self.network.available() == 0 {
                self.network_waits.fetch_add(1, Ordering::Relaxed);
            }
            let base = self.network.acquire(1, cancellation)?;
            let extra = try_extra(&self.network, desired.saturating_sub(1));
            let workers = base.count() + extra.as_ref().map_or(0, Permit::count);
            Some((base, extra, workers))
        } else {
            None
        };
        let desired = match &network_permit {
            Some((_, _, workers)) => desired.min(*workers),
            None => desired,
        };

        if self.metadata.available() == 0 {
            self.metadata_waits.fetch_add(1, Ordering::Relaxed);
        }
        let base = self.metadata.acquire(1, cancellation)?;
        let extra = try_extra(&self.metadata, self.fair_extra(desired.saturating_sub(1)));
        let workers = base.count() + extra.as_ref().map_or(0, Permit::count);
        let (network_base, network_extra) = match network_permit {
            Some((base, extra, _)) => (Some(base), extra),
            None => (None, None),
        };

        Ok(WorkerGrant {
            _admission: admission,
            _metadata: base,
            _metadata_extra: extra,
            _network: network_base,
            _network_extra: network_extra,
            workers,
            network: is_network_target(kind),
        })
    }

    /// Re-acquire exactly `workers` permits for a scan that is resuming.
    ///
    /// A resumed scan already has that many enumeration threads, so taking
    /// fewer permits would under-report the real load. It queues (state
    /// `Queued`) until the machine can give it the same allowance back.
    pub fn regrant(
        &self,
        kind: TargetKind,
        workers: usize,
        control: &ScanControl,
    ) -> Result<WorkerGrant, AcquireError> {
        let cancellation = control.cancellation();
        let workers = workers.clamp(1, self.config.global_worker_budget);
        if self.admission.try_acquire(1).is_none() {
            self.admission_waits.fetch_add(1, Ordering::Relaxed);
        }
        let admission = self.admission.acquire(1, cancellation)?;
        let network = if is_network_target(kind) {
            if self.network.available() < workers {
                self.network_waits.fetch_add(1, Ordering::Relaxed);
            }
            Some(self.network.acquire(workers, cancellation)?)
        } else {
            None
        };
        if self.metadata.available() < workers {
            self.metadata_waits.fetch_add(1, Ordering::Relaxed);
        }
        let metadata = self.metadata.acquire(workers, cancellation)?;
        let workers = metadata.count();
        Ok(WorkerGrant {
            _admission: admission,
            _metadata: metadata,
            _metadata_extra: None,
            _network: network,
            _network_extra: None,
            workers,
            network: is_network_target(kind),
        })
    }

    /// How many *extra* metadata permits this scan may take on top of its
    /// guaranteed one, leaving one permit free for every empty scan slot.
    fn fair_extra(&self, wanted: usize) -> usize {
        let empty_slots = self
            .config
            .max_concurrent_scans
            .saturating_sub(self.running_scans());
        self.metadata
            .available()
            .saturating_sub(empty_slots)
            .min(wanted)
    }

    /// Owner-enrichment workers. Blocks for the first permit only.
    pub fn grant_owner(
        &self,
        requested: usize,
        control: &ScanControl,
    ) -> Result<OwnerGrant, AcquireError> {
        if self.owner.available() == 0 {
            self.owner_waits.fetch_add(1, Ordering::Relaxed);
        }
        let base = self.owner.acquire(1, control.cancellation())?;
        let extra = try_extra(
            &self.owner,
            requested.saturating_sub(1).min(self.owner.available()),
        );
        let workers = base.count() + extra.as_ref().map_or(0, Permit::count);
        Ok(OwnerGrant {
            _base: base,
            _extra: extra,
            workers,
        })
    }

    pub fn snapshot(&self) -> ResourceSnapshot {
        ResourceSnapshot {
            admission: budget_snapshot(&self.admission, &self.admission_waits),
            metadata_workers: budget_snapshot(&self.metadata, &self.metadata_waits),
            network_workers: budget_snapshot(&self.network, &self.network_waits),
            owner_workers: budget_snapshot(&self.owner, &self.owner_waits),
            max_workers_per_scan: self.config.max_workers_per_scan,
            max_workers_per_network_scan: self.config.max_workers_per_network_scan,
            max_registered_scans: self.config.max_registered_scans,
            batch_size: self.config.batch_size,
            queue_capacity_batches: self.config.queue_capacity_batches,
        }
    }
}

/// `WorkerBudget::try_acquire` clamps to at least one permit, so "no extras
/// wanted" has to short-circuit here.
fn try_extra(budget: &WorkerBudget, count: usize) -> Option<Permit> {
    (count > 0).then(|| budget.try_acquire(count)).flatten()
}

fn budget_snapshot(budget: &WorkerBudget, waits: &AtomicU64) -> BudgetSnapshot {
    let available = budget.available();
    BudgetSnapshot {
        capacity: budget.capacity(),
        in_use: budget.capacity() - available,
        available,
        waits: waits.load(Ordering::Relaxed),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn config() -> ScanResourceConfig {
        ScanResourceConfig {
            max_concurrent_scans: 3,
            global_worker_budget: 8,
            max_workers_per_scan: 6,
            max_workers_per_network_scan: 2,
            network_worker_budget: 4,
            owner_worker_budget: 2,
            ..ScanResourceConfig::default()
        }
    }

    #[test]
    fn a_greedy_scan_leaves_one_worker_for_every_empty_slot() {
        let gov = ScanGovernor::new(config());
        let control = ScanControl::new();
        // 8 permits, 3 slots: the first scan may take 6 (its per-scan cap) but
        // must leave 2 free for the two empty slots.
        let first = gov.grant(TargetKind::LocalVolume, 6, &control).unwrap();
        assert_eq!(first.workers(), 6);
        assert_eq!(gov.metadata.available(), 2);

        let second = gov.grant(TargetKind::LocalVolume, 6, &control).unwrap();
        assert_eq!(second.workers(), 1, "leaves one for the last empty slot");
        let third = gov.grant(TargetKind::LocalVolume, 6, &control).unwrap();
        assert_eq!(third.workers(), 1, "every admitted scan gets a worker");
        assert_eq!(gov.metadata.available(), 0);
        assert_eq!(gov.running_scans(), 3);

        drop(second);
        assert_eq!(gov.running_scans(), 2);
        assert_eq!(gov.metadata.available(), 1);
        drop((first, third));
        assert_eq!(gov.metadata_workers_in_use(), 0);
    }

    #[test]
    fn network_scans_use_the_network_preset_and_budget() {
        let gov = ScanGovernor::new(ScanResourceConfig {
            network_worker_budget: 3,
            ..config()
        });
        let control = ScanControl::new();
        let smb = gov.grant(TargetKind::UncPath, 6, &control).unwrap();
        assert_eq!(smb.workers(), 2, "network preset caps this scan at 2");
        assert!(smb.is_network());
        let mapped = gov.grant(TargetKind::MappedDrive, 6, &control).unwrap();
        assert!(mapped.workers() >= 1 && mapped.workers() <= 2);
        assert!(
            gov.snapshot().network_workers.in_use <= 3,
            "never over the network budget"
        );
    }

    #[test]
    fn admission_blocks_beyond_the_concurrency_limit_and_cancels_cleanly() {
        let gov = ScanGovernor::new(ScanResourceConfig {
            max_concurrent_scans: 1,
            global_worker_budget: 4,
            ..config()
        });
        let held = gov
            .grant(TargetKind::LocalVolume, 4, &ScanControl::new())
            .unwrap();
        let control = ScanControl::new();
        let waiter = {
            let control = control.clone();
            let gov = std::sync::Arc::new(gov);
            let g = std::sync::Arc::clone(&gov);
            let handle = std::thread::spawn(move || {
                g.grant(TargetKind::LocalVolume, 1, &control).map(|_| ())
            });
            (gov, handle)
        };
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!waiter.1.is_finished(), "queued behind the running scan");
        control.cancel();
        assert_eq!(waiter.1.join().unwrap(), Err(AcquireError::Cancelled));
        assert_eq!(waiter.0.running_scans(), 1);
        drop(held);
        assert_eq!(waiter.0.running_scans(), 0);
    }

    #[test]
    fn owner_workers_come_from_their_own_budget() {
        let gov = ScanGovernor::new(config());
        let control = ScanControl::new();
        let scan = gov.grant(TargetKind::LocalVolume, 6, &control).unwrap();
        let owners = gov.grant_owner(8, &control).unwrap();
        assert_eq!(owners.workers(), 2, "capped by owner_worker_budget");
        assert_eq!(
            gov.snapshot().metadata_workers.in_use,
            scan.workers(),
            "owner work does not spend metadata permits"
        );
        assert_eq!(gov.snapshot().owner_workers.available, 0);
        drop(owners);
        assert_eq!(gov.snapshot().owner_workers.available, 2);
    }
}
