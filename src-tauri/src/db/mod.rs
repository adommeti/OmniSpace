//! SQLite storage: a lightweight catalog DB plus one database per scan
//! (ADR-001). All access is parameterized; no raw SQL crosses IPC.

pub mod catalog;
pub(crate) mod codec;
pub mod migrations;
pub mod paths;
pub mod retry;
pub mod scan_db;
pub mod writer;

pub use catalog::{
    CatalogDb, CatalogDuplicateRun, CatalogOperation, CatalogOperationItem, CatalogScan,
    OperationItemResult, SavedLocationRow, ScanLifecycle, CATALOG_MIGRATIONS,
};
pub use migrations::{apply_migrations, current_version, Migration};
pub use paths::AppDirs;
pub use retry::{is_lock_contention, with_retry, RetryPolicy};
pub use scan_db::{
    latest_scan_db_version, NewScan, ScanDb, SCAN_DB_MIGRATIONS, SCAN_DB_SECONDARY_INDEXES,
};
pub use writer::{hard_link_stats, ScanWriter};
