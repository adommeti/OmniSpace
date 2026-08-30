//! Thin Tauri transport layer. Commands adapt DTOs to application services and
//! return `Result<T, AppError>`. No business logic lives here.
//!
//! Command families:
//!
//! * `app` — application/diagnostic info (`get_app_info`).
//! * `locations` — scan targets (`list_volumes`, `validate_location`) and the
//!   user's saved locations (`list_saved_locations`, `save_location`,
//!   `update_saved_location`, `remove_saved_location`). Volume enumeration is
//!   Windows-only and returns an empty list elsewhere (ADR-005).
//! * `settings` — non-secret application settings (`get_app_settings`,
//!   `update_app_settings`). Secrets never pass through here.
//! * `scans` — scan lifecycle (`list_scans`, `get_scan`, `start_scans`,
//!   `cancel_scan`, `pause_scan`, `resume_scan`) plus `get_scan_diagnostics`;
//!   events `scan://progress` and `scan://state`.
//! * `duplicates` — staged duplicate analysis (`start_duplicate_run`,
//!   `cancel_duplicate_run`, `list_duplicate_runs`, `get_duplicate_run`,
//!   `delete_duplicate_run`) and its paged views (`get_duplicate_groups`,
//!   `get_duplicate_group_files`, `get_duplicate_failures`); events
//!   `duplicates://progress` and `duplicates://state`.
//! * `operations` — manual file operations (`get_operation_capabilities`,
//!   `preview_operation`, `discard_operation_preview`, `execute_operation`,
//!   `cancel_operation`, `list_operations`, `get_operation`, `get_operation_items`,
//!   `delete_operation`), the per-share quarantine resolver
//!   (`resolve_quarantine_roots`) and the native destination picker
//!   (`pick_destination`); events `operations://progress` and
//!   `operations://state`.
//! * `query` — read-only scan queries over managed [`crate::app_state::AppState`]
//!   (`get_scope_summary`, `list_children`, `get_largest_files`, `search_nodes`,
//!   `get_extension_breakdown`, `get_age_breakdown`, `get_owner_breakdown`,
//!   `get_scan_errors`, `get_node_ancestry`).
//! * `ai` — Synthetic provider configuration and discovery (`get_ai_status`,
//!   `update_ai_settings`, `set_ai_api_key`, `clear_ai_api_key`,
//!   `list_ai_models`, `test_ai_connection`, `cancel_ai_request`) plus the
//!   read-only analyst (`send_ai_chat`); events `ai://delta` and `ai://state`.
//!   The API key travels inward only; no command can return it, and no command
//!   here gives the model a path to `operations` (ADR-014).
//! * `elevation` — the administrator path (`get_elevation_capabilities`,
//!   `get_denied_paths`, `start_elevated_scan`, `cancel_elevated_task`); event
//!   `elevation://state`. `get_denied_paths` is a pure query over the
//!   `scan_errors` rows the scanner already writes. There is no command here
//!   that names a verb, a command line or a destination: what an elevated
//!   OmniSpace process can be asked to do is exactly
//!   `omnispace_helper::protocol::Op`, which in a default build has one variant
//!   (ADR-015 decisions 5 and 10).
//! * `import_export` — `.omniscan` package export/import and CSV/XLSX report
//!   exports (`export_scan`, `import_scan`, `export_csv`, `export_xlsx`,
//!   `cancel_import_export`); events `importExport://progress` and
//!   `importExport://state`.
//! * `diagnostics` — the redacted diagnostics bundle (`export_diagnostics`).
//!   The diagnostics *screen* needs nothing new: it is `get_app_info` plus
//!   `get_scan_diagnostics`. The export takes an explicit `includePaths` that
//!   defaults to `false`; with it unset every path is replaced by a token
//!   derived from a per-export salt that is never written to the file
//!   (PRD FR-1400, SECURITY_AND_PRIVACY.md §128).
//!
//! Adding a command: implement it in a submodule, list it in `handler()`, and
//! add its name to `COMMANDS` in `src/lib/tauri/invoke.ts`.

pub mod ai;
mod app;
pub mod diagnostics;
pub mod duplicates;
pub mod elevation;
pub mod import_export;
pub mod locations;
pub mod operations;
pub mod query;
pub mod scans;
pub mod settings;

pub use app::get_app_info;

pub fn handler<R: tauri::Runtime>() -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static
{
    tauri::generate_handler![
        app::get_app_info,
        locations::list_volumes,
        locations::validate_location,
        locations::list_saved_locations,
        locations::save_location,
        locations::update_saved_location,
        locations::remove_saved_location,
        settings::get_app_settings,
        settings::update_app_settings,
        scans::list_scans,
        scans::get_scan,
        scans::start_scans,
        scans::cancel_scan,
        scans::pause_scan,
        scans::resume_scan,
        scans::get_scan_diagnostics,
        diagnostics::export_diagnostics,
        query::get_scope_summary,
        query::list_children,
        query::get_largest_files,
        query::search_nodes,
        query::get_extension_breakdown,
        query::get_age_breakdown,
        query::get_owner_breakdown,
        query::get_scan_errors,
        query::get_node_ancestry,
        duplicates::start_duplicate_run,
        duplicates::cancel_duplicate_run,
        duplicates::list_duplicate_runs,
        duplicates::get_duplicate_run,
        duplicates::delete_duplicate_run,
        duplicates::get_duplicate_groups,
        duplicates::get_duplicate_group_files,
        duplicates::get_duplicate_failures,
        operations::get_operation_capabilities,
        operations::preview_operation,
        operations::discard_operation_preview,
        operations::execute_operation,
        operations::cancel_operation,
        operations::list_operations,
        operations::get_operation,
        operations::get_operation_items,
        operations::delete_operation,
        operations::resolve_quarantine_roots,
        operations::pick_destination,
        elevation::get_elevation_capabilities,
        elevation::get_denied_paths,
        elevation::start_elevated_scan,
        elevation::cancel_elevated_task,
        import_export::export_scan,
        import_export::import_scan,
        import_export::export_csv,
        import_export::export_xlsx,
        import_export::cancel_import_export,
        ai::get_ai_status,
        ai::update_ai_settings,
        ai::set_ai_api_key,
        ai::clear_ai_api_key,
        ai::list_ai_models,
        ai::test_ai_connection,
        ai::send_ai_chat,
        ai::cancel_ai_request,
    ]
}
