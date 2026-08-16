//! `settings` command family: `get_app_settings`, `update_app_settings`.
//! Non-secret application settings (PRD FR-1300), stored in the catalog DB.
//! Thin wrapper over `CatalogDb::get_setting`/`set_setting`; mirrors the
//! `AppSettings` DTO in `src/lib/tauri/dto/settings.ts` exactly.

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::app_state::AppState;
use crate::domain::{PerformancePreset, ReparsePolicy, ScanProfile};
use crate::error::{AppError, AppResult};

/// Catalog settings key under which the user's app settings are stored.
///
/// `CatalogDb::set_setting` refuses secret-looking *keys*, but this is one
/// structured blob under a fixed key, so that guard never inspects the value
/// and does not constrain what [`AppSettings`] may carry. `exclusions` is
/// already free text, so treat every string field here as user-visible,
/// unencrypted storage: secrets belong in the OS secret store, never here.
pub const APP_SETTINGS_SETTING_KEY: &str = "app.settings";

pub const GLOBAL_SCAN_CONCURRENCY_RANGE: (u32, u32) = (1, 8);
pub const METADATA_WORKERS_RANGE: (u32, u32) = (1, 32);
pub const OWNER_WORKERS_RANGE: (u32, u32) = (1, 16);
pub const LOCAL_HASH_WORKERS_RANGE: (u32, u32) = (1, 16);
pub const NETWORK_HASH_WORKERS_RANGE: (u32, u32) = (1, 8);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanDefaultSettings {
    pub profile: ScanProfile,
    pub collect_owner: bool,
    pub reparse_policy: ReparsePolicy,
    pub performance_preset: PerformancePreset,
    pub exclusions: Vec<String>,
    /// Offer "remember this location" checked by default.
    pub remember_locations: bool,
}

impl Default for ScanDefaultSettings {
    fn default() -> Self {
        Self {
            profile: ScanProfile::Standard,
            collect_owner: false,
            reparse_policy: ReparsePolicy::Never,
            performance_preset: PerformancePreset::Balanced,
            exclusions: Vec::new(),
            remember_locations: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PerformanceSettings {
    pub global_scan_concurrency: u32,
    pub metadata_workers: u32,
    pub owner_workers: u32,
    pub local_hash_workers: u32,
    pub network_hash_workers: u32,
}

impl Default for PerformanceSettings {
    fn default() -> Self {
        Self {
            global_scan_concurrency: 4,
            metadata_workers: 8,
            owner_workers: 2,
            local_hash_workers: 4,
            network_hash_workers: 2,
        }
    }
}

impl PerformanceSettings {
    /// Clamp every field into its supported range (mirrors `PERFORMANCE_LIMITS`
    /// in `src/lib/tauri/dto/settings.ts`). Never fails: out-of-range input is
    /// pulled to the nearest bound rather than rejected.
    pub fn validated(self) -> Self {
        Self {
            global_scan_concurrency: self.global_scan_concurrency.clamp(
                GLOBAL_SCAN_CONCURRENCY_RANGE.0,
                GLOBAL_SCAN_CONCURRENCY_RANGE.1,
            ),
            metadata_workers: self
                .metadata_workers
                .clamp(METADATA_WORKERS_RANGE.0, METADATA_WORKERS_RANGE.1),
            owner_workers: self
                .owner_workers
                .clamp(OWNER_WORKERS_RANGE.0, OWNER_WORKERS_RANGE.1),
            local_hash_workers: self
                .local_hash_workers
                .clamp(LOCAL_HASH_WORKERS_RANGE.0, LOCAL_HASH_WORKERS_RANGE.1),
            network_hash_workers: self
                .network_hash_workers
                .clamp(NETWORK_HASH_WORKERS_RANGE.0, NETWORK_HASH_WORKERS_RANGE.1),
        }
    }
}

/// Non-secret application settings (PRD FR-1300). Secrets (AI keys) never
/// appear here; they live in the OS secret store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// Schema version of this DTO. Private so only this module can construct
    /// one, and always written as `1` regardless of what a client supplies.
    version: u8,
    pub scan_defaults: ScanDefaultSettings,
    pub performance: PerformanceSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: 1,
            scan_defaults: ScanDefaultSettings::default(),
            performance: PerformanceSettings::default(),
        }
    }
}

impl AppSettings {
    /// Force the schema version to `1` and clamp performance values, so
    /// neither a hostile client nor a stale on-disk row can hand the UI
    /// something the type system already promises is valid.
    fn validated(mut self) -> Self {
        self.version = 1;
        self.performance = self.performance.validated();
        self
    }
}

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

/// Load settings from the catalog, degrading to defaults when there is
/// nothing stored yet (fresh install) or when a stored row no longer decodes
/// (schema drift, hand-edited DB) — the Settings page must show *something*
/// rather than fail to load (GitHub issue #4).
pub fn get(state: &AppState) -> AppResult<AppSettings> {
    let catalog = state
        .catalog
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let settings = match catalog.get_setting::<AppSettings>(APP_SETTINGS_SETTING_KEY) {
        Ok(Some(settings)) => settings,
        Ok(None) => AppSettings::default(),
        Err(e) if e.code == "SETTING_DECODE" => AppSettings::default(),
        Err(e) => return Err(e),
    };
    // Always clamped: an older/looser build may have written a row outside
    // today's ranges.
    Ok(settings.validated())
}

/// Normalise and persist. `version` is forced to `1` and performance values
/// are clamped rather than rejected, matching the mock backend's behaviour.
pub fn update(state: &AppState, settings: AppSettings) -> AppResult<AppSettings> {
    let settings = settings.validated();
    let catalog = state
        .catalog
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    catalog.set_setting(
        APP_SETTINGS_SETTING_KEY,
        &settings,
        crate::scan::time::now_ms(),
    )?;
    Ok(settings)
}

// ---------------------------------------------------------------------------
// Tauri command wrappers (names mirrored in `src/lib/tauri/invoke.ts`)
// ---------------------------------------------------------------------------

async fn blocking<T, F>(state: &State<'_, AppState>, f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&AppState) -> AppResult<T> + Send + 'static,
{
    let snapshot = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&snapshot))
        .await
        .map_err(|e| {
            AppError::internal("SETTINGS_TASK_FAILED", "Settings command did not complete")
                .with_details(e.to_string())
        })?
}

#[tauri::command]
pub async fn get_app_settings(state: State<'_, AppState>) -> AppResult<AppSettings> {
    blocking(&state, get).await
}

#[tauri::command]
pub async fn update_app_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> AppResult<AppSettings> {
    blocking(&state, move |s| update(s, settings)).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn state(tmp: &tempfile::TempDir) -> AppState {
        AppState::new(tmp.path().join("OmniSpace")).unwrap()
    }

    #[test]
    fn fresh_state_returns_documented_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let settings = get(&state(&tmp)).unwrap();
        assert_eq!(settings, AppSettings::default());
        assert_eq!(settings.scan_defaults.profile, ScanProfile::Standard);
        assert!(!settings.scan_defaults.collect_owner);
        assert_eq!(settings.scan_defaults.reparse_policy, ReparsePolicy::Never);
        assert_eq!(
            settings.scan_defaults.performance_preset,
            PerformancePreset::Balanced
        );
        assert!(settings.scan_defaults.exclusions.is_empty());
        assert!(settings.scan_defaults.remember_locations);
        assert_eq!(settings.performance.global_scan_concurrency, 4);
        assert_eq!(settings.performance.metadata_workers, 8);
        assert_eq!(settings.performance.owner_workers, 2);
        assert_eq!(settings.performance.local_hash_workers, 4);
        assert_eq!(settings.performance.network_hash_workers, 2);
    }

    #[test]
    fn update_then_get_round_trips_through_the_db() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OmniSpace");
        let mut settings = AppSettings::default();
        settings.scan_defaults.profile = ScanProfile::Admin;
        settings.scan_defaults.collect_owner = true;
        settings.performance.metadata_workers = 12;
        let updated = update(&AppState::new(root.clone()).unwrap(), settings.clone()).unwrap();
        assert_eq!(updated.scan_defaults.profile, ScanProfile::Admin);

        // A second AppState over the same root proves this actually persisted,
        // not just an in-process cache.
        let reopened = AppState::new(root).unwrap();
        let fetched = get(&reopened).unwrap();
        assert_eq!(fetched.scan_defaults.profile, ScanProfile::Admin);
        assert!(fetched.scan_defaults.collect_owner);
        assert_eq!(fetched.performance.metadata_workers, 12);
    }

    #[test]
    fn out_of_range_performance_values_are_clamped_both_directions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OmniSpace");
        let settings = AppSettings {
            performance: PerformanceSettings {
                global_scan_concurrency: 0,
                metadata_workers: 0,
                owner_workers: 0,
                local_hash_workers: 0,
                network_hash_workers: 0,
            },
            ..AppSettings::default()
        };
        let updated = update(&AppState::new(root.clone()).unwrap(), settings).unwrap();
        assert_eq!(updated.performance.global_scan_concurrency, 1);
        assert_eq!(updated.performance.metadata_workers, 1);
        assert_eq!(updated.performance.owner_workers, 1);
        assert_eq!(updated.performance.local_hash_workers, 1);
        assert_eq!(updated.performance.network_hash_workers, 1);

        let high = AppSettings {
            performance: PerformanceSettings {
                global_scan_concurrency: 999,
                metadata_workers: 999,
                owner_workers: 999,
                local_hash_workers: 999,
                network_hash_workers: 999,
            },
            ..AppSettings::default()
        };
        let updated = update(&AppState::new(root.clone()).unwrap(), high).unwrap();
        assert_eq!(updated.performance.global_scan_concurrency, 8);
        assert_eq!(updated.performance.metadata_workers, 32);
        assert_eq!(updated.performance.owner_workers, 16);
        assert_eq!(updated.performance.local_hash_workers, 16);
        assert_eq!(updated.performance.network_hash_workers, 8);

        // The clamped value is also what is stored, not just what is returned.
        let fetched = get(&AppState::new(root).unwrap()).unwrap();
        assert_eq!(fetched.performance.metadata_workers, 32);
    }

    #[test]
    fn client_supplied_version_is_normalised_to_one() {
        let tmp = tempfile::tempdir().unwrap();
        let json = serde_json::json!({
            "version": 99,
            "scanDefaults": {
                "profile": "standard",
                "collectOwner": false,
                "reparsePolicy": "never",
                "performancePreset": "balanced",
                "exclusions": [],
                "rememberLocations": true,
            },
            "performance": {
                "globalScanConcurrency": 4,
                "metadataWorkers": 8,
                "ownerWorkers": 2,
                "localHashWorkers": 4,
                "networkHashWorkers": 2,
            },
        });
        let settings: AppSettings = serde_json::from_value(json).unwrap();
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(serde_json::to_value(&updated).unwrap()["version"], 1);
    }

    #[test]
    fn corrupt_stored_value_degrades_to_defaults() {
        let tmp = tempfile::tempdir().unwrap();
        let app_state = state(&tmp);
        {
            let catalog = app_state.catalog.lock().unwrap();
            catalog
                .set_setting(
                    APP_SETTINGS_SETTING_KEY,
                    &serde_json::json!({"scanDefaults": "not an object"}),
                    1,
                )
                .unwrap();
        }
        assert_eq!(get(&app_state).unwrap(), AppSettings::default());
    }

    #[test]
    fn exclusions_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OmniSpace");
        let mut settings = AppSettings::default();
        settings.scan_defaults.exclusions = vec!["*.tmp".to_string(), "node_modules".to_string()];
        update(&AppState::new(root.clone()).unwrap(), settings).unwrap();
        let fetched = get(&AppState::new(root).unwrap()).unwrap();
        assert_eq!(
            fetched.scan_defaults.exclusions,
            vec!["*.tmp".to_string(), "node_modules".to_string()]
        );
    }

    #[test]
    fn serde_is_camel_case_and_matches_ts_field_names() {
        let json = serde_json::to_value(AppSettings::default()).unwrap();
        assert_eq!(json["version"], 1);
        let scan_defaults = &json["scanDefaults"];
        assert!(scan_defaults.get("profile").is_some());
        assert!(scan_defaults.get("collectOwner").is_some());
        assert!(scan_defaults.get("reparsePolicy").is_some());
        assert!(scan_defaults.get("performancePreset").is_some());
        assert!(scan_defaults.get("exclusions").is_some());
        assert!(scan_defaults.get("rememberLocations").is_some());
        let performance = &json["performance"];
        assert!(performance.get("globalScanConcurrency").is_some());
        assert!(performance.get("metadataWorkers").is_some());
        assert!(performance.get("ownerWorkers").is_some());
        assert!(performance.get("localHashWorkers").is_some());
        assert!(performance.get("networkHashWorkers").is_some());
    }
}
