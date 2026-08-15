//! Scan subsystem: orchestrator + `Scanner` trait + platform adapters.
//!
//! The scanner emits records/batches and errors through a `ScanSink`. It knows
//! nothing about React, Tauri events, or SQLite table layout.

pub mod mock;
pub mod orchestrator;
pub mod traits;
#[cfg(windows)]
pub mod windows;

pub use mock::MockScanner;
pub use orchestrator::{ScanManager, ScanManagerConfig, ScanSessionSnapshot};
pub use traits::{ScanFailure, ScanOutcome, ScanSink, Scanner};
