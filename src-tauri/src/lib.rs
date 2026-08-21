//! OmniSpace AI application core.
//!
//! Module boundaries (see `ARCHITECTURE.md` §3 and `docs/adr/ADR-001.md`):
//!
//! * `app_state` — managed state (storage dirs, catalog, query service, scan
//!   manager) for commands.
//! * `commands` — thin Tauri transport layer; no business logic.
//! * `domain` — newtypes and core records shared by every service.
//! * `scan` — orchestrator, bounded pipeline, `Scanner` trait, mock and
//!   Windows adapters, crash recovery.
//! * `db` — SQLite (catalog + one DB per scan), migrations, batch writer.
//! * `fixtures` — deterministic synthetic trees for tests and benchmarks.
//! * `query` — sole read path for UI and AI.
//! * `duplicates` — staged, explicit duplicate detection: size candidates,
//!   optional fingerprint, SHA-256, optional byte verification, with its own
//!   results database per run.
//! * `operations` — manual copy/move/rename/archive/recycle/quarantine/delete:
//!   typed plans, preview, revalidation before every mutation, and a journal.
//! * `elevation` — the administrator path: one UAC prompt bounded to one root
//!   and one operation class, served by the separate `omnispace-helper` crate.
//!   Holds no route to `operations` and none to `ai` (ADR-015).
//! * `ai`, `import_export`, `security`, `enrichment`, `diagnostics` — service
//!   interfaces filled in later phases.

pub mod ai;
pub mod app_state;
pub mod commands;
pub mod db;
pub mod diagnostics;
pub mod domain;
pub mod duplicates;
pub mod elevation;
pub mod enrichment;
pub mod error;
pub mod fixtures;
pub mod import_export;
pub mod locations;
pub mod operations;
pub mod query;
pub mod scan;
pub mod security;

use std::sync::Arc;
use std::time::Duration;

use ai::{AiEvent, AiEventSink};
pub use app_state::AppState;
use duplicates::{DuplicateEvent, DuplicateEventSink};
use elevation::{ElevationEvent, ElevationEventSink};
pub use error::{AppError, AppResult, ErrorCategory};
use import_export::{ImportExportEvent, ImportExportEventSink};
use operations::{OperationEvent, OperationEventSink};
use scan::{ScanEvent, ScanEventSink};
use tauri::{Emitter, Manager};

/// Emits scan events to every webview (`scan://progress`, `scan://state`).
struct TauriScanEvents(tauri::AppHandle);

impl ScanEventSink for TauriScanEvents {
    fn scan_event(&self, event: &ScanEvent) {
        // A closed webview is not an error for the pipeline.
        let _ = self.0.emit(event.channel(), event);
    }
}

/// Emits duplicate-run events (`duplicates://progress`, `duplicates://state`).
struct TauriDuplicateEvents(tauri::AppHandle);

impl DuplicateEventSink for TauriDuplicateEvents {
    fn emit(&self, event: DuplicateEvent) {
        let _ = self.0.emit(event.channel(), &event);
    }
}

/// Emits file-operation events (`operations://progress`, `operations://state`).
struct TauriOperationEvents(tauri::AppHandle);

impl OperationEventSink for TauriOperationEvents {
    fn emit(&self, event: OperationEvent) {
        let _ = self.0.emit(event.channel(), &event);
    }
}

/// Emits elevated-task lifecycle events (`elevation://state`). One channel, not
/// the progress/state pair: a build whose only privileged verb is `EnumerateDir`
/// has no per-item progress to throttle (ADR-015 decision 5).
struct TauriElevationEvents(tauri::AppHandle);

impl ElevationEventSink for TauriElevationEvents {
    fn emit(&self, event: ElevationEvent) {
        let _ = self.0.emit(event.channel(), &event);
    }
}

/// Emits import/export job events (`importExport://progress`,
/// `importExport://state`). The wire payload is the bare
/// `ImportExportProgress` -- `channel()` carries the progress/state split,
/// not an envelope field -- so this unwraps the event before emitting.
struct TauriImportExportEvents(tauri::AppHandle);

impl ImportExportEventSink for TauriImportExportEvents {
    fn emit(&self, event: ImportExportEvent) {
        let channel = event.channel();
        let _ = self.0.emit(channel, event.progress());
    }
}

/// Emits analyst events (`ai://delta` for answer text, `ai://state` for
/// lifecycle transitions and finished tool calls).
struct TauriAiEvents(tauri::AppHandle);

impl AiEventSink for TauriAiEvents {
    fn emit(&self, event: AiEvent) {
        let _ = self.0.emit(event.channel(), &event);
    }
}

/// How long shutdown waits for cancelled scans to persist their partial state.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

/// Build the Tauri application. Kept separate from `run` so tests and future
/// integration harnesses can construct the builder without starting the loop.
pub fn build_app() -> tauri::Builder<tauri::Wry> {
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());

    // Gated to match the dependency, which is declared for the same targets.
    // Registering it unconditionally would fail to compile on mobile -- the
    // crate would not be there -- and would also leave the capability file
    // referencing permissions the ACL could not resolve.
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());

    builder
        .setup(|app| {
            let root = app.path().app_local_data_dir()?;
            let events = Arc::new(TauriScanEvents(app.handle().clone()));
            let duplicate_events = Arc::new(TauriDuplicateEvents(app.handle().clone()));
            let operation_events = Arc::new(TauriOperationEvents(app.handle().clone()));
            let import_export_events = Arc::new(TauriImportExportEvents(app.handle().clone()));
            let ai_events = Arc::new(TauriAiEvents(app.handle().clone()));
            let elevation_events = Arc::new(TauriElevationEvents(app.handle().clone()));
            let state = AppState::with_events(
                root,
                events,
                duplicate_events,
                operation_events,
                import_export_events,
                ai_events,
                elevation_events,
            )?;
            // Label scans interrupted by a previous crash. Runs off the main
            // thread; large partial databases take seconds to finalize.
            let recovery = state.clone();
            std::thread::Builder::new()
                .name("omnispace-scan-recovery".into())
                .spawn(move || {
                    if let Err(err) = recovery.recover_incomplete_scans() {
                        eprintln!("scan recovery failed: {err}");
                    }
                })?;
            app.manage(state);
            Ok(())
        })
        .invoke_handler(commands::handler())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = match build_app().build(tauri::generate_context!()) {
        Ok(app) => app,
        Err(err) => {
            eprintln!("error while building OmniSpace AI: {err}");
            std::process::exit(1);
        }
    };
    app.run(|handle, event| {
        if let tauri::RunEvent::ExitRequested { .. } = event {
            if let Some(state) = handle.try_state::<AppState>() {
                shutdown_scans(&state);
            }
        }
    });
}

/// Cancel running scans and give them a bounded grace period to finalize so
/// their partial results are inspectable after restart. Anything still running
/// afterwards is labelled by recovery on the next start.
pub fn shutdown_scans(state: &AppState) {
    state.scans.cancel_all();
    let deadline = std::time::Instant::now() + SHUTDOWN_GRACE;
    for session in state.scans.list_sessions() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let _ = state.scans.wait(&session.scan_id, remaining);
    }
}
