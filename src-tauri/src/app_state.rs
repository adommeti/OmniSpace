//! Managed application state shared by Tauri commands.
//!
//! Constructed once in `build_app().setup` from the platform app-local data
//! directory and registered via `app.manage(...)`. Commands borrow it through
//! `tauri::State<'_, AppState>`; the plain-function command bodies take
//! `&AppState` so they are testable without a Tauri runtime.

use std::path::PathBuf;
use std::sync::Arc;

use crate::db::AppDirs;
use crate::error::AppResult;
use crate::query::SqliteQueryService;

pub struct AppState {
    pub dirs: AppDirs,
    /// Sole read path for the UI (ARCHITECTURE.md §9).
    pub query: Arc<SqliteQueryService>,
}

impl AppState {
    /// Ensure the storage layout under `root` exists and wire the query
    /// service to it. The catalog DB is opened in a later phase.
    pub fn new(root: PathBuf) -> AppResult<Self> {
        let dirs = AppDirs::new(root);
        dirs.ensure()?;
        let query = Arc::new(SqliteQueryService::new(dirs.clone()));
        Ok(Self { dirs, query })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn new_creates_layout() {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        assert!(state.dirs.scans_dir().is_dir());
        assert!(state.dirs.logs_dir().is_dir());
    }
}
