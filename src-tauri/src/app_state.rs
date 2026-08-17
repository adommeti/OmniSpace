//! Managed application state shared by Tauri commands.
//!
//! Constructed once in `build_app().setup` from the platform app-local data
//! directory and registered via `app.manage(...)`. Commands borrow it through
//! `tauri::State<'_, AppState>`; the plain-function command bodies take
//! `&AppState` so they are testable without a Tauri runtime. Every field is
//! cheap to clone (`Arc`s) so command wrappers can move a copy onto the
//! blocking pool.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use crate::ai::config::SECRET_SERVICE;
use crate::ai::fake::FakeProvider;
use crate::ai::provider::AiProvider;
use crate::ai::service::AiService;
use crate::ai::synthetic::SyntheticProvider;
use crate::db::{AppDirs, CatalogDb};
use crate::duplicates::{
    DuplicateEventSink, DuplicateManager, DuplicateResourceConfig, NoopDuplicateEvents,
    DUPLICATE_RESOURCES_SETTING_KEY,
};
use crate::error::AppResult;
use crate::import_export::{ImportExportEventSink, ImportExportManager, NoopImportExportEvents};
use crate::operations::{NoopOperationEvents, OperationEventSink, OperationManager};
use crate::query::{QueryService, SqliteQueryService};
#[cfg(not(windows))]
use crate::scan::MockScannerFactory;
use crate::scan::{
    recover_incomplete_scans, NoopEvents, RecoveredScan, ScanEventSink, ScanManager,
    ScanResourceConfig, ScannerFactory, SCAN_RESOURCES_SETTING_KEY,
};
use crate::security::{InMemorySecretStore, OsSecretStore, SecretStore, UnavailableSecretStore};

/// Production scanner on Windows; the deterministic mock everywhere else
/// (there is no non-Windows enumerator by design — see ADR-005).
#[cfg(windows)]
fn default_scanner_factory() -> Arc<dyn ScannerFactory> {
    Arc::new(crate::scan::WindowsScannerFactory::default())
}

#[cfg(not(windows))]
fn default_scanner_factory() -> Arc<dyn ScannerFactory> {
    Arc::new(MockScannerFactory::from_env())
}

#[derive(Clone)]
pub struct AppState {
    pub dirs: AppDirs,
    /// Sole read path for the UI (ARCHITECTURE.md §9).
    pub query: Arc<SqliteQueryService>,
    pub catalog: Arc<Mutex<CatalogDb>>,
    pub scans: Arc<ScanManager>,
    pub scanners: Arc<dyn ScannerFactory>,
    /// Staged duplicate detection. Reads file contents, so it exists but does
    /// nothing until the user explicitly starts a run.
    pub duplicates: Arc<DuplicateManager>,
    /// Manual file operations. The only component in the process that mutates
    /// the user's filesystem, and only from a previewed, confirmed plan.
    pub operations: Arc<OperationManager>,
    /// `.omniscan` package export/import and CSV/XLSX report exports.
    pub import_export: Arc<ImportExportManager>,
    /// Synthetic provider configuration and discovery. Holds the only path to
    /// the stored API key, and has no reference to `operations` (ADR-013).
    pub ai: Arc<AiService>,
}

/// Windows Credential Manager / macOS Keychain, or a store that refuses to
/// pretend. A missing credential store must not stop the app from starting:
/// everything except AI configuration still works.
fn production_secret_store() -> Arc<dyn SecretStore> {
    match OsSecretStore::new(SECRET_SERVICE) {
        Ok(store) => Arc::new(store),
        Err(err) => {
            eprintln!("secret store unavailable: {err}");
            Arc::new(UnavailableSecretStore)
        }
    }
}

impl AppState {
    /// Headless state (events discarded). Used by tests and tools.
    ///
    /// The AI service is deliberately *not* the production one here: tests get
    /// the scripted provider and a process-local secret store, so `cargo test`
    /// never opens a socket and never prompts for the developer's keychain.
    pub fn new(root: PathBuf) -> AppResult<Self> {
        let mut state = Self::with_events(
            root,
            Arc::new(NoopEvents),
            Arc::new(NoopDuplicateEvents),
            Arc::new(NoopOperationEvents),
            Arc::new(NoopImportExportEvents),
        )?;
        state.ai = Arc::new(AiService::new(
            Arc::clone(&state.catalog),
            InMemorySecretStore::shared() as Arc<dyn SecretStore>,
            Arc::new(FakeProvider::with_defaults()) as Arc<dyn AiProvider>,
        ));
        Ok(state)
    }

    /// Ensure the storage layout under `root` exists, open the catalog, load
    /// the resource configuration and wire the query service + scan manager.
    pub fn with_events(
        root: PathBuf,
        events: Arc<dyn ScanEventSink>,
        duplicate_events: Arc<dyn DuplicateEventSink>,
        operation_events: Arc<dyn OperationEventSink>,
        import_export_events: Arc<dyn ImportExportEventSink>,
    ) -> AppResult<Self> {
        let dirs = AppDirs::new(root);
        dirs.ensure()?;
        let catalog = CatalogDb::open(dirs.catalog_db())?;
        let config = catalog
            .get_setting::<ScanResourceConfig>(SCAN_RESOURCES_SETTING_KEY)
            .unwrap_or(None)
            .unwrap_or_default()
            .validated();
        let duplicate_config = catalog
            .get_setting::<DuplicateResourceConfig>(DUPLICATE_RESOURCES_SETTING_KEY)
            .unwrap_or(None)
            .unwrap_or_default()
            .validated();
        let catalog = Arc::new(Mutex::new(catalog));
        let query = Arc::new(SqliteQueryService::new(dirs.clone()));
        let scans = Arc::new(ScanManager::new(
            config,
            dirs.clone(),
            Arc::clone(&catalog),
            events,
        ));
        let duplicates = Arc::new(DuplicateManager::new(
            duplicate_config,
            dirs.clone(),
            Arc::clone(&catalog),
            duplicate_events,
        ));
        let operations = Arc::new(OperationManager::new(
            dirs.clone(),
            Arc::clone(&catalog),
            operation_events,
        ));
        let import_export = Arc::new(ImportExportManager::new(
            dirs.clone(),
            Arc::clone(&catalog),
            Arc::clone(&query) as Arc<dyn QueryService>,
            import_export_events,
        ));
        let ai = Arc::new(AiService::new(
            Arc::clone(&catalog),
            production_secret_store(),
            Arc::new(SyntheticProvider::new()?) as Arc<dyn AiProvider>,
        ));
        Ok(Self {
            dirs,
            query,
            catalog,
            scans,
            scanners: default_scanner_factory(),
            duplicates,
            operations,
            import_export,
            ai,
        })
    }

    /// Discover scans left incomplete by a previous process and label them.
    /// Holds the catalog lock for the duration; call once at start-up from a
    /// background thread.
    ///
    /// The live-session set is read *after* the catalog lock is taken. Reading
    /// it first left a window in which a scan could register, create its
    /// database and write its catalog row before recovery locked the catalog —
    /// recovery then treated that live scan as a crashed one and ran
    /// `finalize` on the database its own writer was still committing to.
    pub fn recover_incomplete_scans(&self) -> AppResult<Vec<RecoveredScan>> {
        let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
        let live: HashSet<_> = self
            .scans
            .list_sessions()
            .into_iter()
            .map(|s| s.scan_id)
            .collect();
        let recovered =
            recover_incomplete_scans(&self.dirs, &catalog, &live, crate::scan::time::now_ms())?;
        for r in &recovered {
            self.query.evict(&r.scan_id);
        }
        Ok(recovered)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn new_creates_layout_and_opens_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        assert!(state.dirs.scans_dir().is_dir());
        assert!(state.dirs.logs_dir().is_dir());
        assert!(state.dirs.catalog_db().is_file());
        assert_eq!(state.scans.config().batch_size, 2_000);
        assert!(state.recover_incomplete_scans().unwrap().is_empty());
    }

    #[test]
    fn resource_config_is_read_from_catalog_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OmniSpace");
        {
            let dirs = AppDirs::new(&root);
            dirs.ensure().unwrap();
            let catalog = CatalogDb::open(dirs.catalog_db()).unwrap();
            catalog
                .set_setting(
                    SCAN_RESOURCES_SETTING_KEY,
                    &serde_json::json!({"batchSize": 500, "queueCapacityBatches": 9999}),
                    1,
                )
                .unwrap();
        }
        let state = AppState::new(root).unwrap();
        assert_eq!(state.scans.config().batch_size, 500);
        assert_eq!(state.scans.config().queue_capacity_batches, 64, "clamped");
    }
}
