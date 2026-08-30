//! `settings` command family: `get_app_settings`, `update_app_settings`.
//! Non-secret application settings (PRD FR-1300), stored in the catalog DB.
//! Thin wrapper over `CatalogDb::get_setting`/`set_setting`; mirrors the
//! `AppSettings` DTO in `src/lib/tauri/dto/settings.ts` exactly.

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::app_state::AppState;
use crate::domain::{CollisionPolicy, PerformancePreset, ReparsePolicy, ScanProfile};
use crate::error::{AppError, AppResult};
use crate::operations::quarantine::share_of;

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

/// Defaults that prefill an operation prompt (spec §1). The prompt still
/// opens; nothing here is a destination the user did not see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationDefaults {
    /// Never `Overwrite`: `validated` coerces it to `Skip`. Overwrite stays a
    /// per-item choice in the preview.
    #[serde(default)]
    pub collision_policy: CollisionPolicy,
    /// Absolute folder, or `None` for "always ask".
    #[serde(default)]
    pub archive_folder: Option<String>,
    /// Absolute folder, or `None` for "always ask".
    #[serde(default)]
    pub copy_move_destination: Option<String>,
}

impl Default for OperationDefaults {
    fn default() -> Self {
        Self {
            collision_policy: CollisionPolicy::Skip,
            archive_folder: None,
            copy_move_destination: None,
        }
    }
}

/// One share → its quarantine folder (PRD FR-905 same-share preference).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareQuarantine {
    /// `\\server\share`, lowercase after `validated`.
    pub share: String,
    /// Absolute path on that share.
    pub root: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmbQuarantineSettings {
    #[serde(default)]
    pub shares: Vec<ShareQuarantine>,
}

/// A full path on either platform: UNC, drive-rooted (`D:\` or `D:/`), or
/// POSIX-absolute. `Path::is_absolute` alone says `false` for `D:\x` on macOS,
/// where the tests and the developer build run, so the drive form is checked
/// by hand. Only backslash UNC is share-aware here: `//srv/share` passes as
/// POSIX-absolute but is not recognised by `share_of`.
fn is_full_path(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Decided by shape, not by `Path::is_absolute`, which is platform
    // specific: `/var/tmp` is absolute on macOS and relative on Windows, and
    // the row must validate the same way everywhere the mock does.
    if share_of(trimmed).is_some() || trimmed.starts_with('/') {
        return true;
    }
    let mut chars = trimmed.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(drive), Some(':'), Some('\\' | '/')) if drive.is_ascii_alphabetic()
    )
}

fn full_path_or_none(value: Option<String>) -> Option<String> {
    value
        .filter(|v| is_full_path(v))
        .map(|v| v.trim().to_string())
}

impl OperationDefaults {
    fn validated(self) -> Self {
        Self {
            collision_policy: match self.collision_policy {
                CollisionPolicy::Overwrite => CollisionPolicy::Skip,
                other => other,
            },
            archive_folder: full_path_or_none(self.archive_folder),
            copy_move_destination: full_path_or_none(self.copy_move_destination),
        }
    }
}

impl SmbQuarantineSettings {
    /// Normalise each `share` to lowercase `\\server\share`; drop entries whose
    /// share is not a UNC share, whose root is not a full path, or whose root
    /// is not on that share; collapse duplicate shares (last wins, first
    /// position kept). The row is never rejected as a whole.
    fn validated(self) -> Self {
        let mut shares: Vec<ShareQuarantine> = Vec::with_capacity(self.shares.len());
        for entry in self.shares {
            let Some(share) = share_of(entry.share.trim()) else {
                continue;
            };
            let root = entry.root.trim().to_string();
            if !is_full_path(&root) || share_of(&root).as_deref() != Some(share.as_str()) {
                continue;
            }
            match shares.iter_mut().find(|s| s.share == share) {
                Some(existing) => existing.root = root,
                None => shares.push(ShareQuarantine { share, root }),
            }
        }
        Self { shares }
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
    /// Added after v1 shipped; `default` keeps older rows decoding (spec §1
    /// decision 3). `version` stays 1.
    #[serde(default)]
    pub operations: OperationDefaults,
    #[serde(default)]
    pub smb_quarantine: SmbQuarantineSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: 1,
            scan_defaults: ScanDefaultSettings::default(),
            performance: PerformanceSettings::default(),
            operations: OperationDefaults::default(),
            smb_quarantine: SmbQuarantineSettings::default(),
        }
    }
}

impl AppSettings {
    /// Force the schema version to `1`, clamp performance values, coerce the
    /// operation defaults and drop invalid share entries, so neither a hostile
    /// client nor a stale on-disk row can hand the UI something the type
    /// system already promises is valid.
    fn validated(mut self) -> Self {
        self.version = 1;
        self.performance = self.performance.validated();
        self.operations = self.operations.validated();
        self.smb_quarantine = self.smb_quarantine.validated();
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

    #[test]
    fn a_row_without_the_operation_fields_still_decodes_to_defaults() {
        // A row written by a build before these fields existed.
        let json = serde_json::json!({
            "version": 1,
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
        assert_eq!(settings.operations, OperationDefaults::default());
        assert_eq!(settings.smb_quarantine, SmbQuarantineSettings::default());
        assert_eq!(settings.operations.collision_policy, CollisionPolicy::Skip);
        assert_eq!(settings.operations.archive_folder, None);
        assert_eq!(settings.operations.copy_move_destination, None);
        assert!(settings.smb_quarantine.shares.is_empty());
    }

    #[test]
    fn operation_defaults_round_trip_through_the_db() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OmniSpace");
        let mut settings = AppSettings::default();
        settings.operations.collision_policy = CollisionPolicy::KeepBoth;
        settings.operations.archive_folder = Some("D:\\Archives".to_string());
        settings.operations.copy_move_destination = Some("\\\\fs01\\eng\\staging".to_string());
        settings.smb_quarantine.shares = vec![ShareQuarantine {
            share: "\\\\fs01\\eng".to_string(),
            root: "\\\\fs01\\eng\\.omnispace-quarantine".to_string(),
        }];
        update(&AppState::new(root.clone()).unwrap(), settings.clone()).unwrap();
        let fetched = get(&AppState::new(root).unwrap()).unwrap();
        assert_eq!(fetched.operations, settings.operations);
        assert_eq!(fetched.smb_quarantine, settings.smb_quarantine);
    }

    #[test]
    fn overwrite_is_never_a_default() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = AppSettings::default();
        settings.operations.collision_policy = CollisionPolicy::Overwrite;
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(updated.operations.collision_policy, CollisionPolicy::Skip);
    }

    #[test]
    fn relative_default_folders_become_none() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = AppSettings::default();
        settings.operations.archive_folder = Some("archives".to_string());
        settings.operations.copy_move_destination = Some("  ".to_string());
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(updated.operations.archive_folder, None);
        assert_eq!(updated.operations.copy_move_destination, None);

        let mut settings = AppSettings::default();
        settings.operations.archive_folder = Some("D:\\Archives".to_string());
        settings.operations.copy_move_destination = Some("\\\\fs01\\eng\\staging".to_string());
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(
            updated.operations.archive_folder.as_deref(),
            Some("D:\\Archives")
        );
        assert_eq!(
            updated.operations.copy_move_destination.as_deref(),
            Some("\\\\fs01\\eng\\staging")
        );
    }

    #[test]
    fn share_entries_are_normalised_dropped_and_deduplicated() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = AppSettings::default();
        settings.smb_quarantine.shares = vec![
            // Kept, share lowercased.
            ShareQuarantine {
                share: "\\\\FS01\\Eng".to_string(),
                root: "\\\\fs01\\eng\\q-first".to_string(),
            },
            // Dropped: root is on a different share.
            ShareQuarantine {
                share: "\\\\fs02\\home$".to_string(),
                root: "\\\\fs01\\eng\\.omnispace-quarantine".to_string(),
            },
            // Dropped: root is not absolute.
            ShareQuarantine {
                share: "\\\\fs03\\finance".to_string(),
                root: "quarantine".to_string(),
            },
            // Dropped: share is not a UNC share.
            ShareQuarantine {
                share: "D:\\".to_string(),
                root: "D:\\q".to_string(),
            },
            // Duplicate of the first share: last wins, position of the first kept.
            ShareQuarantine {
                share: "\\\\fs01\\eng\\".to_string(),
                root: "\\\\FS01\\ENG\\q-last".to_string(),
            },
            ShareQuarantine {
                share: "\\\\fs03\\finance".to_string(),
                root: "\\\\fs03\\finance\\.omnispace-quarantine".to_string(),
            },
        ];
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(
            updated.smb_quarantine.shares,
            vec![
                ShareQuarantine {
                    share: "\\\\fs01\\eng".to_string(),
                    root: "\\\\FS01\\ENG\\q-last".to_string(),
                },
                ShareQuarantine {
                    share: "\\\\fs03\\finance".to_string(),
                    root: "\\\\fs03\\finance\\.omnispace-quarantine".to_string(),
                },
            ]
        );
    }

    #[test]
    fn full_path_detection_is_platform_independent() {
        assert!(is_full_path("D:\\Archives"));
        assert!(is_full_path("d:/archives"));
        assert!(is_full_path("\\\\fs01\\eng\\q"));
        assert!(is_full_path("/var/tmp"));
        assert!(!is_full_path("archives"));
        assert!(!is_full_path(""));
        assert!(!is_full_path("   "));
        assert!(!is_full_path("D:archives"));
        assert!(!is_full_path("\\\\fs01"));
        assert!(!is_full_path("\\\\"));
    }

    #[test]
    fn new_fields_serialise_camel_case() {
        let json = serde_json::to_value(AppSettings::default()).unwrap();
        let operations = &json["operations"];
        assert_eq!(operations["collisionPolicy"], "skip");
        assert!(operations.get("archiveFolder").is_some());
        assert!(operations.get("copyMoveDestination").is_some());
        assert!(json["smbQuarantine"]["shares"]
            .as_array()
            .unwrap()
            .is_empty());
    }
}
