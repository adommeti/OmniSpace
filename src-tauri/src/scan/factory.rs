//! Chooses the `Scanner` implementation for a target.
//!
//! On Windows `WindowsScannerFactory` (see `scan::windows`) is the default;
//! everywhere else the deterministic mock generator, seeded from the target
//! path so repeated dev scans of one location produce the same tree.

use std::sync::Arc;

use crate::domain::{ScanOptions, ScanTarget};
use crate::error::AppResult;
use crate::fixtures::FixtureSpec;

use super::mock::MockScanner;
use super::traits::Scanner;

pub trait ScannerFactory: Send + Sync {
    fn create(&self, target: &ScanTarget, options: &ScanOptions) -> AppResult<Arc<dyn Scanner>>;
}

/// Development/test factory: synthetic nested trees, no filesystem access.
#[derive(Debug, Clone)]
pub struct MockScannerFactory {
    /// Files per generated tree (directories scale with it inside the spec).
    pub files: u64,
}

impl Default for MockScannerFactory {
    fn default() -> Self {
        Self { files: 96_000 }
    }
}

impl MockScannerFactory {
    /// Environment override for development builds: `OMNISPACE_MOCK_FILES=1920000`
    /// makes every mock scan generate that many files (≈2M rows with the
    /// 1:24 directory ratio) so the UI can be exercised against a
    /// multi-million-row database on macOS/Linux. Invalid or absent → default.
    pub const FILES_ENV: &'static str = "OMNISPACE_MOCK_FILES";

    pub fn from_env() -> Self {
        let files = std::env::var(Self::FILES_ENV)
            .ok()
            .and_then(|raw| raw.trim().replace('_', "").parse::<u64>().ok())
            .filter(|n| (1..=50_000_000).contains(n));
        match files {
            Some(files) => Self { files },
            None => Self::default(),
        }
    }
}

impl ScannerFactory for MockScannerFactory {
    fn create(&self, target: &ScanTarget, options: &ScanOptions) -> AppResult<Arc<dyn Scanner>> {
        let mut spec = FixtureSpec::medium(MockScanner::seed_for_path(&target.display_path));
        spec.root_display_path = target.display_path.clone();
        spec.files = self.files;
        spec.directories = u32::try_from(self.files / 24).unwrap_or(u32::MAX).max(1);
        if !options.collect_owner {
            spec.owners.clear();
        }
        spec.allocated_available = options.collect_allocated_size;
        spec.now = super::time::now_ms();
        Ok(Arc::new(MockScanner::generated(spec)))
    }
}
