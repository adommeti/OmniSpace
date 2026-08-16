//! `locations` command family: `list_volumes`, `validate_location`,
//! `list_saved_locations`, `save_location`, `update_saved_location`,
//! `remove_saved_location`. Thin wrappers over `locations::saved` and
//! `locations::volumes` — no business logic lives here (CLAUDE.md).

use tauri::State;

use crate::app_state::AppState;
use crate::error::{AppError, AppResult};
use crate::locations::{
    self, LocationValidation, SaveLocationRequest, SavedLocation, SavedLocationPatch,
    ValidateLocationRequest, VolumeInfo,
};

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

pub fn volumes(_state: &AppState) -> AppResult<Vec<VolumeInfo>> {
    locations::list_volumes()
}

pub fn validate(
    _state: &AppState,
    request: &ValidateLocationRequest,
) -> AppResult<LocationValidation> {
    locations::validate_location(request)
}

pub fn list_saved(state: &AppState) -> AppResult<Vec<SavedLocation>> {
    locations::list_saved_locations(state)
}

pub fn save(state: &AppState, request: &SaveLocationRequest) -> AppResult<SavedLocation> {
    locations::save_location(state, request)
}

pub fn update_saved(
    state: &AppState,
    location_id: &str,
    patch: &SavedLocationPatch,
) -> AppResult<SavedLocation> {
    locations::update_saved_location(state, location_id, patch)
}

pub fn remove_saved(state: &AppState, location_id: &str) -> AppResult<()> {
    locations::remove_saved_location(state, location_id)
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
            AppError::internal("LOCATION_TASK_FAILED", "Location command did not complete")
                .with_details(e.to_string())
        })?
}

#[tauri::command]
pub async fn list_volumes(state: State<'_, AppState>) -> AppResult<Vec<VolumeInfo>> {
    blocking(&state, volumes).await
}

#[tauri::command]
pub async fn validate_location(
    state: State<'_, AppState>,
    request: ValidateLocationRequest,
) -> AppResult<LocationValidation> {
    blocking(&state, move |s| validate(s, &request)).await
}

#[tauri::command]
pub async fn list_saved_locations(state: State<'_, AppState>) -> AppResult<Vec<SavedLocation>> {
    blocking(&state, list_saved).await
}

#[tauri::command]
pub async fn save_location(
    state: State<'_, AppState>,
    request: SaveLocationRequest,
) -> AppResult<SavedLocation> {
    blocking(&state, move |s| save(s, &request)).await
}

#[tauri::command]
pub async fn update_saved_location(
    state: State<'_, AppState>,
    location_id: String,
    patch: SavedLocationPatch,
) -> AppResult<SavedLocation> {
    blocking(&state, move |s| update_saved(s, &location_id, &patch)).await
}

#[tauri::command]
pub async fn remove_saved_location(
    state: State<'_, AppState>,
    location_id: String,
) -> AppResult<()> {
    blocking(&state, move |s| remove_saved(s, &location_id)).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::domain::{ScanProfile, TargetKind};

    fn state(tmp: &tempfile::TempDir) -> AppState {
        AppState::new(tmp.path().join("OmniSpace")).unwrap()
    }

    #[test]
    fn plain_bodies_round_trip_through_the_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);

        // `cfg!(windows)` folds at compile time, so combining it with `||`
        // silently makes one side of this assertion vacuous depending on the
        // build platform — that is exactly the bug being fixed here. Split
        // into two non-vacuous, platform-gated assertions instead: empty
        // off Windows (ADR-005, no enumerator), a tolerant shape check on
        // Windows (a real runner always has at least `C:`).
        #[cfg(not(windows))]
        assert!(
            volumes(&s).unwrap().is_empty(),
            "no volume enumerator outside Windows (ADR-005)"
        );
        #[cfg(windows)]
        {
            let vols = volumes(&s).unwrap();
            for v in &vols {
                assert_eq!(
                    v.drive_letter.chars().count(),
                    1,
                    "drive_letter must be a single char: {v:?}"
                );
                assert!(
                    v.root_path.len() >= 3
                        && v.root_path.as_bytes()[1] == b':'
                        && v.root_path.ends_with('\\'),
                    "root_path must look like X:\\: {v:?}"
                );
            }
        }

        let saved = save(
            &s,
            &SaveLocationRequest {
                display_path: "D:\\Data".into(),
                target_kind: TargetKind::LocalFolder,
                display_name: "Data".into(),
                pinned: None,
                default_profile: Some(ScanProfile::Quick),
                default_exclusions: None,
            },
        )
        .unwrap();
        assert_eq!(saved.default_profile, ScanProfile::Quick);

        let listed = list_saved(&s).unwrap();
        assert_eq!(listed.len(), 1);

        let updated = update_saved(
            &s,
            &saved.location_id,
            &SavedLocationPatch {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(updated.pinned);

        remove_saved(&s, &saved.location_id).unwrap();
        assert!(list_saved(&s).unwrap().is_empty());

        let err = update_saved(&s, "missing", &SavedLocationPatch::default()).unwrap_err();
        assert_eq!(err.code, "LOCATION_NOT_FOUND");
    }

    #[test]
    fn validate_plain_body_matches_service_function() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let result = validate(
            &s,
            &ValidateLocationRequest {
                path: "Q:\\".into(),
            },
        )
        .unwrap();
        assert_eq!(result.access, crate::locations::LocationAccess::Unavailable);
    }
}
