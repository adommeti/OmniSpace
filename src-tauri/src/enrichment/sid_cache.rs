//! Bounded SID→account-name cache shared by every scan in the process.
//!
//! Issue #49: the production resolver keeps this map for the life of the
//! process, so its bound must not depend on how many SIDs a scan happens to
//! meet. Keying is per *principal* (the engine asks once per distinct SID per
//! scan), which today caps it at the number of accounts owning objects on the
//! volume; the capacity here is the hard ceiling that turns a future
//! per-file keying mistake into a visible eviction count instead of resident
//! memory that grows with the scan.
//!
//! Eviction is safe for correctness: a missing entry only means the next scan
//! repeats the deterministic `LookupAccountSidW` call for that SID. Transient
//! lookup failures are never inserted, so nothing cached is ever stale.

use std::collections::{HashMap, VecDeque};

/// Default ceiling on cached principals. A few thousand distinct owners is
/// already an extreme volume; each entry is two short strings.
pub const SID_NAME_CACHE_CAPACITY: usize = 4096;

/// Insertion-ordered map with FIFO eviction once `capacity` is reached.
///
/// FIFO rather than LRU on purpose: within one scan every SID is asked for
/// exactly once, so recency carries no signal, and the two-collection layout
/// keeps lookups a single hash probe.
#[derive(Debug)]
pub struct SidNameCache {
    map: HashMap<String, Option<String>>,
    order: VecDeque<String>,
    capacity: usize,
    evictions: u64,
}

impl Default for SidNameCache {
    fn default() -> Self {
        Self::with_capacity(SID_NAME_CACHE_CAPACITY)
    }
}

impl SidNameCache {
    /// Cache holding at most `capacity` principals (at least one).
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            map: HashMap::with_capacity(capacity),
            order: VecDeque::with_capacity(capacity),
            capacity,
            evictions: 0,
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Number of entries dropped to stay under `capacity`. Non-zero means the
    /// process met more distinct principals than the ceiling; a value that
    /// grows with scan size means something is keying per file.
    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    /// `Some(&None)` is a cached "definitively unresolved" SID; `None` is a
    /// miss the caller must resolve.
    pub fn get(&self, sid: &str) -> Option<&Option<String>> {
        self.map.get(sid)
    }

    /// Records `sid`, evicting the oldest entry when full. Re-inserting a
    /// live key replaces its value without consuming another slot.
    pub fn insert(&mut self, sid: String, name: Option<String>) {
        if let Some(slot) = self.map.get_mut(&sid) {
            *slot = name;
            return;
        }
        while self.map.len() >= self.capacity {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
            self.evictions += 1;
        }
        self.order.push_back(sid.clone());
        self.map.insert(sid, name);
    }
}
