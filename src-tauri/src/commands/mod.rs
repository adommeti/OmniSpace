//! Thin Tauri transport layer. Commands adapt DTOs to application services and
//! return `Result<T, AppError>`. No business logic lives here.
//!
//! Command families:
//!
//! * `app` — application/diagnostic info (`get_app_info`).
//! * `scans` — scan lifecycle (`list_scans`, `get_scan`, `start_scans`,
//!   `cancel_scan`, `pause_scan`, `resume_scan`) plus `get_scan_diagnostics`;
//!   events `scan://progress` and `scan://state`.
//! * `query` — read-only scan queries over managed [`crate::app_state::AppState`]
//!   (`get_scope_summary`, `list_children`, `get_largest_files`, `search_nodes`,
//!   `get_extension_breakdown`, `get_age_breakdown`, `get_owner_breakdown`,
//!   `get_scan_errors`, `get_node_ancestry`).
//!
//! Adding a command: implement it in a submodule, list it in `handler()`, and
//! add its name to `COMMANDS` in `src/lib/tauri/invoke.ts`.

mod app;
pub mod query;
pub mod scans;

pub use app::get_app_info;

pub fn handler<R: tauri::Runtime>() -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static
{
    tauri::generate_handler![
        app::get_app_info,
        scans::list_scans,
        scans::get_scan,
        scans::start_scans,
        scans::cancel_scan,
        scans::pause_scan,
        scans::resume_scan,
        scans::get_scan_diagnostics,
        query::get_scope_summary,
        query::list_children,
        query::get_largest_files,
        query::search_nodes,
        query::get_extension_breakdown,
        query::get_age_breakdown,
        query::get_owner_breakdown,
        query::get_scan_errors,
        query::get_node_ancestry,
    ]
}
