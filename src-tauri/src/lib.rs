//! OmniSpace AI application core.
//!
//! Module boundaries (see `ARCHITECTURE.md` §3 and `docs/adr/ADR-001.md`):
//!
//! * `app_state` — managed state (storage dirs + query service) for commands.
//! * `commands` — thin Tauri transport layer; no business logic.
//! * `domain` — newtypes and core records shared by every service.
//! * `scan` — orchestrator, `Scanner` trait, mock and Windows adapters.
//! * `db` — SQLite (catalog + one DB per scan), migrations, batch writer.
//! * `fixtures` — deterministic synthetic trees for tests and benchmarks.
//! * `query` — sole read path for UI and AI.
//! * `duplicates`, `operations`, `ai`, `import_export`, `security`,
//!   `enrichment`, `diagnostics` — service interfaces filled in later phases.

pub mod ai;
pub mod app_state;
pub mod commands;
pub mod db;
pub mod diagnostics;
pub mod domain;
pub mod duplicates;
pub mod enrichment;
pub mod error;
pub mod fixtures;
pub mod import_export;
pub mod operations;
pub mod query;
pub mod scan;
pub mod security;

pub use app_state::AppState;
pub use error::{AppError, AppResult, ErrorCategory};
use tauri::Manager;

/// Build the Tauri application. Kept separate from `run` so tests and future
/// integration harnesses can construct the builder without starting the loop.
pub fn build_app() -> tauri::Builder<tauri::Wry> {
    tauri::Builder::default()
        .setup(|app| {
            let root = app.path().app_local_data_dir()?;
            app.manage(AppState::new(root)?);
            Ok(())
        })
        .invoke_handler(commands::handler())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if let Err(err) = build_app().run(tauri::generate_context!()) {
        // Nothing sensible can be done if the runtime cannot start; surface and exit.
        eprintln!("error while running OmniSpace AI: {err}");
        std::process::exit(1);
    }
}
