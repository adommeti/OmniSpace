//! Scan subsystem: orchestrator + bounded pipeline + `Scanner` trait + adapters.
//!
//! The scanner emits records/batches and errors through a `ScanSink`. It knows
//! nothing about React, Tauri events, or SQLite table layout. `ScanManager`
//! wires a scanner to a `ScanWriter` through the bounded pipeline, one session
//! per scan, and reports through `ScanEventSink`.

pub mod api;
pub mod budget;
pub mod config;
pub mod factory;
pub mod governor;
pub mod mock;
pub mod orchestrator;
pub mod pipeline;
pub mod recovery;
pub mod summary;
pub mod time;
pub mod traits;
pub mod windows;

pub use api::{
    start_scans, RejectedScanTarget, ScanOptionsRequest, ScanTargetRequest, StartScansRequest,
    StartScansResponse, StartedScan,
};
pub use budget::{Permit, WorkerBudget};
pub use config::{is_network_target, ScanResourceConfig, SCAN_RESOURCES_SETTING_KEY};
pub use factory::{MockScannerFactory, ScannerFactory};
pub use governor::{BudgetSnapshot, OwnerGrant, ResourceSnapshot, ScanGovernor, WorkerGrant};
pub use mock::{MockScanner, RecordFault};
pub use orchestrator::{
    CollectingEvents, NoopEvents, ScanEventSink, ScanManager, ScanManagerConfig,
    ScanSessionSnapshot, StartScan,
};
pub use pipeline::{PipelineConfig, PipelineMetrics, PipelineWriter, ProgressCell};
pub use recovery::{recover_incomplete_scans, RecoveredScan};
pub use summary::{ScanEvent, ScanEventKind, ScanSummary};
pub use traits::{ScanFailure, ScanOutcome, ScanSink, Scanner};
#[cfg(windows)]
pub use windows::WindowsScannerFactory;
pub use windows::{EnumeratorConfig, WindowsDirectoryScanner};
