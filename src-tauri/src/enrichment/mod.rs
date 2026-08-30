//! Post-enumeration enrichment (ARCHITECTURE.md §12, PRD FR-400).
//!
//! Owner collection is deliberately *not* part of the enumeration loop:
//! reading a security descriptor costs an extra open per object and, on
//! remote shares, a round trip. Instead, once the enumeration pipeline has
//! committed every row, [`engine::enrich_owners`] walks the finished
//! database in id order with a bounded worker pool, writes owner SIDs back
//! by node id, resolves each *unique* SID once through a caching
//! [`SidResolver`] and stores the mapping in the scan's `owner_names` table.
//!
//! Platform seams: [`OwnerEnricher`] / [`SidResolver`] are implemented over
//! Win32 in `scan::windows::win32_owner` and by deterministic mocks here for
//! non-Windows development and tests.

pub mod engine;
mod mock;
mod sid_cache;

use std::fmt;

pub use engine::{
    enrich_owners, OwnerEnrichmentConfig, OwnerEnrichmentOutcome, OwnerProgress, PHASE_OWNER,
};
pub use mock::{MockOwnerEnricher, MockSidResolver};
pub use sid_cache::{SidNameCache, SID_NAME_CACHE_CAPACITY};

/// A failed owner lookup for one object. Preserved as a `scan_errors` row
/// with `phase = "owner"`; never aborts the pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerLookupError {
    /// Win32 error code when one exists.
    pub os_code: Option<i32>,
    pub message: String,
}

impl OwnerLookupError {
    pub fn new(os_code: Option<i32>, message: impl Into<String>) -> Self {
        Self {
            os_code,
            message: message.into(),
        }
    }
}

impl fmt::Display for OwnerLookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.os_code {
            Some(code) => write!(f, "{} (Win32 error {code})", self.message),
            None => f.write_str(&self.message),
        }
    }
}

/// Produces the owner SID (string form, `S-1-5-…`) of one filesystem object.
///
/// `Ok(None)` means the platform cannot state an owner for this object (the
/// row keeps whatever it already holds); `Err` is a per-object failure that
/// is recorded and skipped.
pub trait OwnerEnricher: Send + Sync {
    fn owner_sid(&self, display_path: &str) -> Result<Option<String>, OwnerLookupError>;
}

/// Resolves a SID string to `DOMAIN\name`.
///
/// Implementations must cache: the engine already asks once per *distinct*
/// SID per scan, but a process-wide cache avoids repeating domain lookups
/// across scans. `Ok(None)` = unresolved (deleted account, unreachable
/// domain, well-known SID without a local name); the SID stays visible.
pub trait SidResolver: Send + Sync {
    fn resolve(&self, sid: &str) -> Result<Option<String>, OwnerLookupError>;
}
