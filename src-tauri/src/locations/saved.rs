//! Saved locations: what the user has pointed a scan at before, persisted in
//! the catalog DB (PRD FR-103), plus the reachability probe behind
//! `validate_location` (PRD FR-102).
//!
//! `save_location` is an upsert keyed on `display_path`, case-insensitively —
//! Windows paths are not case sensitive, so `D:\Data` and `d:\data` must
//! resolve to the same saved location rather than collide on the column's
//! `UNIQUE` constraint.

use std::sync::PoisonError;

use serde::{Deserialize, Serialize};

use crate::app_state::AppState;
use crate::db::{CatalogDb, SavedLocationRow};
use crate::domain::{ScanProfile, TargetKind};
use crate::error::{AppError, AppResult, ErrorCategory};

use super::path::{parse_location, validate_exclusion, ParsedLocation};
use super::volumes::{volume_for_letter, VolumeKind};
use super::{LocationAccess, LocationValidation, ValidateLocationRequest};

/// Wire DTO for a saved location. Mirrors the TypeScript `SavedLocation` in
/// `src/lib/tauri/dto/locations.ts` field-for-field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLocation {
    pub location_id: String,
    pub display_name: String,
    pub display_path: String,
    pub target_kind: TargetKind,
    pub pinned: bool,
    pub default_profile: ScanProfile,
    pub default_exclusions: Vec<String>,
    /// ISO-8601; absent when the location has never been scanned. The
    /// catalog stores this as epoch millis — converted at the DTO boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scanned_at: Option<String>,
    pub access: LocationAccess,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveLocationRequest {
    pub display_path: String,
    pub target_kind: TargetKind,
    pub display_name: String,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub default_profile: Option<ScanProfile>,
    #[serde(default)]
    pub default_exclusions: Option<Vec<String>>,
}

/// Partial update. Every field absent from the wire payload means "leave
/// unchanged" — that is why every field is `Option<T>` with `#[serde(default)]`
/// rather than the struct itself being optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLocationPatch {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub pinned: Option<bool>,
    #[serde(default)]
    pub default_profile: Option<ScanProfile>,
    #[serde(default)]
    pub default_exclusions: Option<Vec<String>>,
}

/// Catalog row -> wire DTO. `last_scanned_at` converts epoch millis to
/// ISO-8601; an unrecognised stored `access` value degrades to `Unknown`
/// rather than failing the read.
fn to_wire(row: SavedLocationRow) -> SavedLocation {
    SavedLocation {
        location_id: row.location_id,
        display_name: row.display_name,
        display_path: row.display_path,
        target_kind: row.target_kind,
        pinned: row.pinned,
        default_profile: row.default_profile,
        default_exclusions: row.default_exclusions,
        last_scanned_at: row.last_scanned_at.map(crate::scan::time::iso8601_utc),
        access: LocationAccess::from_str_lossy(&row.access),
    }
}

/// Deterministic, stable-across-reinstalls id derived from the saved
/// location's normalised path. Uses FNV-1a (64-bit) rather than pulling in a
/// uuid crate: the id only needs to be stable and collision-resistant for the
/// small number of locations a user saves, not cryptographically strong.
/// Hashing the lower-cased path keeps the id itself case-insensitive too,
/// which is a nice-to-have (not load-bearing — case-insensitive matching is
/// what actually prevents duplicate rows, see [`find_existing`]).
fn generate_location_id(display_path: &str) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut hash = FNV_OFFSET;
    for byte in display_path.to_ascii_lowercase().bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("loc-{hash:016x}")
}

/// Validate every exclusion pattern, rejecting the whole call on the first
/// bad one rather than silently dropping it.
fn validate_exclusions(patterns: &[String]) -> AppResult<Vec<String>> {
    patterns.iter().map(|p| validate_exclusion(p)).collect()
}

/// The client picks `target_kind`, but nothing upstream of this constrains it
/// to match the path it is saving — a UNC path could be posted as
/// `LocalVolume`, or a drive path as `UncPath`, and it would be stored
/// verbatim and later branched on downstream.
///
/// `parse_location` is the syntactic source of truth for what a path's shape
/// implies, but it can only ever produce `LocalVolume`/`LocalFolder`/`UncPath`
/// (see its module doc) — `MappedDrive` requires a live volume probe that
/// only `validate_drive` can do. So the one legitimate divergence allowed
/// here is a drive path saved as `MappedDrive`; everything else must match
/// `parse_location`'s own classification exactly.
fn check_target_kind(parsed: &ParsedLocation, requested: TargetKind) -> AppResult<()> {
    let consistent = requested == parsed.target_kind
        || (requested == TargetKind::MappedDrive && parsed.drive_letter.is_some());
    if consistent {
        return Ok(());
    }
    Err(AppError::validation(
        "LOCATION_KIND_MISMATCH",
        format!(
            "'{}' does not match the requested location kind ({requested:?}); it looks like {:?}.",
            parsed.display_path, parsed.target_kind
        ),
    )
    .with_path(parsed.display_path.clone()))
}

/// `find_saved_location_by_path` is an exact (case-sensitive) match; Windows
/// paths are not case sensitive, so fall back to a case-insensitive scan of
/// the (small) saved-location list when the exact lookup misses.
fn find_existing(catalog: &CatalogDb, display_path: &str) -> AppResult<Option<SavedLocationRow>> {
    if let Some(row) = catalog.find_saved_location_by_path(display_path)? {
        return Ok(Some(row));
    }
    Ok(catalog
        .list_saved_locations()?
        .into_iter()
        .find(|row| row.display_path.eq_ignore_ascii_case(display_path)))
}

pub fn list_saved_locations(state: &AppState) -> AppResult<Vec<SavedLocation>> {
    let catalog = state.catalog.lock().unwrap_or_else(PoisonError::into_inner);
    Ok(catalog
        .list_saved_locations()?
        .into_iter()
        .map(to_wire)
        .collect())
}

pub fn save_location(state: &AppState, request: &SaveLocationRequest) -> AppResult<SavedLocation> {
    let parsed = parse_location(&request.display_path)?;
    check_target_kind(&parsed, request.target_kind)?;
    let requested_exclusions = request
        .default_exclusions
        .as_deref()
        .map(validate_exclusions)
        .transpose()?;

    let catalog = state.catalog.lock().unwrap_or_else(PoisonError::into_inner);
    // ASCII-only fold, matching Windows path semantics. The mock (TS) backend
    // dedups saves with `.toLowerCase()`, which folds full Unicode — a save
    // differing only by non-ASCII case would collide there but not here.
    // Deliberate (Windows paths are the ASCII-normalised case that matters),
    // not an oversight.
    let existing = find_existing(&catalog, &parsed.display_path)?;

    let location_id = existing
        .as_ref()
        .map(|r| r.location_id.clone())
        .unwrap_or_else(|| generate_location_id(&parsed.display_path));
    let display_name = {
        let trimmed = request.display_name.trim();
        if trimmed.is_empty() {
            parsed.display_path.clone()
        } else {
            trimmed.to_string()
        }
    };
    let pinned = request
        .pinned
        .or(existing.as_ref().map(|r| r.pinned))
        .unwrap_or(false);
    let default_profile = request
        .default_profile
        .or(existing.as_ref().map(|r| r.default_profile))
        .unwrap_or(ScanProfile::Standard);
    let default_exclusions = requested_exclusions
        .or(existing.as_ref().map(|r| r.default_exclusions.clone()))
        .unwrap_or_default();
    let last_scanned_at = existing.as_ref().and_then(|r| r.last_scanned_at);
    let access = existing
        .as_ref()
        .map(|r| r.access.clone())
        .unwrap_or_else(|| LocationAccess::Unknown.as_str().to_string());
    let created_at = existing
        .as_ref()
        .map(|r| r.created_at)
        .unwrap_or_else(crate::scan::time::now_ms);

    let row = SavedLocationRow {
        location_id,
        display_name,
        display_path: parsed.display_path,
        target_kind: request.target_kind,
        pinned,
        default_profile,
        default_exclusions,
        last_scanned_at,
        access,
        created_at,
    };
    catalog
        .upsert_saved_location(&row)
        .map_err(|e| map_display_path_conflict(e, &row.display_path))?;
    Ok(to_wire(row))
}

/// `saved_locations.display_path` is `UNIQUE` with no `COLLATE NOCASE` (see
/// module doc) — SQLite only rejects a byte-identical duplicate, not a
/// case-differing one. `find_existing` closes that gap within one process
/// (the `state.catalog` mutex is held across find+upsert here), but a second
/// app instance, or a hand-edited/imported catalog, can already hold two rows
/// that satisfy SQL uniqueness while violating the app's case-insensitive
/// invariant. Should a write ever collide for real, turn the resulting
/// `SQLITE_FAILURE` into something a user can act on instead of leaking it.
///
/// `CatalogDb::upsert_saved_location` already runs the `rusqlite::Error`
/// through `AppError`'s blanket `From` impl (via `?`) before this ever sees
/// it, so there is no `rusqlite::Error`/`ErrorCode` left to match on here —
/// only the resulting `AppError`'s `code`/`details`.
fn map_display_path_conflict(err: AppError, display_path: &str) -> AppError {
    let is_display_path_conflict = err.code == "SQLITE_FAILURE"
        && err
            .details
            .as_deref()
            .is_some_and(|d| d.contains("UNIQUE constraint failed") && d.contains("display_path"));
    if is_display_path_conflict {
        AppError::validation(
            "LOCATION_PATH_CONFLICT",
            "Another saved location already uses this path (possibly in a different letter \
             case). Refresh your saved locations and try again.",
        )
        .with_path(display_path)
    } else {
        err
    }
}

pub fn update_saved_location(
    state: &AppState,
    location_id: &str,
    patch: &SavedLocationPatch,
) -> AppResult<SavedLocation> {
    let catalog = state.catalog.lock().unwrap_or_else(PoisonError::into_inner);
    let mut row = catalog.get_saved_location(location_id)?.ok_or_else(|| {
        AppError::validation(
            "LOCATION_NOT_FOUND",
            "That saved location no longer exists.",
        )
    })?;

    if let Some(name) = &patch.display_name {
        let trimmed = name.trim();
        row.display_name = if trimmed.is_empty() {
            row.display_path.clone()
        } else {
            trimmed.to_string()
        };
    }
    if let Some(pinned) = patch.pinned {
        row.pinned = pinned;
    }
    if let Some(profile) = patch.default_profile {
        row.default_profile = profile;
    }
    if let Some(exclusions) = &patch.default_exclusions {
        row.default_exclusions = validate_exclusions(exclusions)?;
    }

    catalog.upsert_saved_location(&row)?;
    Ok(to_wire(row))
}

/// Removing an id that no longer exists succeeds silently — the caller's
/// desired end state ("this location is not saved") already holds.
pub fn remove_saved_location(state: &AppState, location_id: &str) -> AppResult<()> {
    let catalog = state.catalog.lock().unwrap_or_else(PoisonError::into_inner);
    catalog.remove_saved_location(location_id)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// validate_location (PRD FR-102)
// ---------------------------------------------------------------------------

pub fn validate_location(request: &ValidateLocationRequest) -> AppResult<LocationValidation> {
    let parsed = parse_location(&request.path)?;
    let checked_at = crate::scan::time::iso8601_utc(crate::scan::time::now_ms());
    match parsed.drive_letter {
        Some(letter) => validate_drive(parsed, letter, checked_at),
        None => Ok(validate_unc(parsed, checked_at)),
    }
}

fn base_validation(parsed: &ParsedLocation, checked_at: String) -> LocationValidation {
    LocationValidation {
        display_path: parsed.display_path.clone(),
        target_kind: parsed.target_kind,
        access: LocationAccess::Unknown,
        filesystem: None,
        capacity_bytes: None,
        free_bytes: None,
        checked_at,
        warnings: parsed.warnings.clone(),
        error: None,
    }
}

/// `parse_location` cannot know whether a drive letter is a mapped network
/// drive — that only shows up once the volume is enumerated — so this is the
/// one place `target_kind` gets reclassified to `MappedDrive`.
fn validate_drive(
    parsed: ParsedLocation,
    letter: char,
    checked_at: String,
) -> AppResult<LocationValidation> {
    let base = base_validation(&parsed, checked_at);
    let upper = letter.to_ascii_uppercase();
    match volume_for_letter(letter)? {
        None => Ok(LocationValidation {
            access: LocationAccess::Unavailable,
            error: Some(
                AppError::new(
                    ErrorCategory::Filesystem,
                    "DRIVE_NOT_FOUND",
                    format!("There is no drive {upper}: on this computer."),
                )
                .with_path(parsed.display_path)
                .with_os_code(3),
            ),
            ..base
        }),
        Some(volume) if !volume.ready => {
            let mapped = matches!(volume.kind, VolumeKind::Mapped);
            let error = if mapped {
                AppError::new(
                    ErrorCategory::Network,
                    "MAPPED_DRIVE_DISCONNECTED",
                    format!("Mapped drive {upper}: is disconnected."),
                )
                .with_os_code(53)
                .retryable(true)
            } else {
                AppError::new(
                    ErrorCategory::Filesystem,
                    "DEVICE_NOT_READY",
                    format!("Drive {upper}: is not ready."),
                )
                .with_os_code(21)
                .retryable(true)
            };
            Ok(LocationValidation {
                access: LocationAccess::Unavailable,
                target_kind: if mapped {
                    TargetKind::MappedDrive
                } else {
                    parsed.target_kind
                },
                error: Some(error.with_path(parsed.display_path)),
                ..base
            })
        }
        Some(volume) => {
            let mapped = matches!(volume.kind, VolumeKind::Mapped);
            Ok(LocationValidation {
                access: LocationAccess::Available,
                target_kind: if mapped {
                    TargetKind::MappedDrive
                } else {
                    parsed.target_kind
                },
                filesystem: volume.filesystem,
                capacity_bytes: volume.capacity_bytes,
                free_bytes: volume.free_bytes,
                ..base
            })
        }
    }
}

/// Honest reachability probe for a UNC share: `std::fs::metadata` is enough
/// to distinguish reachable / permission-denied / unreachable without
/// collecting credentials, and the OS error code (when present) tells us
/// whether the failure was a network-layer one.
///
/// Capacity/free bytes for a remote share are not obtainable this way (that
/// needs `GetDiskFreeSpaceExW` against the UNC root, which is extra Win32
/// work out of scope here) — both are left `None` on success, matching the
/// "unset means genuinely unknown" contract the DTO already uses elsewhere.
fn validate_unc(parsed: ParsedLocation, checked_at: String) -> LocationValidation {
    let base = base_validation(&parsed, checked_at);
    match std::fs::metadata(&parsed.display_path) {
        Ok(_) => LocationValidation {
            access: LocationAccess::Available,
            ..base
        },
        Err(io_err) => {
            let os_code = io_err.raw_os_error();
            if io_err.kind() == std::io::ErrorKind::PermissionDenied {
                return LocationValidation {
                    access: LocationAccess::Denied,
                    error: Some(unc_error(
                        ErrorCategory::Permission,
                        "ACCESS_DENIED",
                        "Access is denied for your current Windows identity.",
                        os_code,
                        false,
                        &parsed.display_path,
                    )),
                    ..base
                };
            }
            let network = os_code.is_some_and(ErrorCategory::is_network_os_code);
            LocationValidation {
                access: LocationAccess::Unavailable,
                error: Some(unc_error(
                    ErrorCategory::Network,
                    "TARGET_UNREACHABLE",
                    "The network path was not found.",
                    os_code,
                    network,
                    &parsed.display_path,
                )),
                ..base
            }
        }
    }
}

fn unc_error(
    category: ErrorCategory,
    code: &str,
    message: &str,
    os_code: Option<i32>,
    retryable: bool,
    path: &str,
) -> AppError {
    let mut err = AppError::new(category, code, message)
        .with_path(path)
        .retryable(retryable);
    if let Some(code) = os_code {
        err = err.with_os_code(code);
    }
    err
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn state(tmp: &tempfile::TempDir) -> AppState {
        AppState::new(tmp.path().join("OmniSpace")).unwrap()
    }

    fn request(path: &str, name: &str) -> SaveLocationRequest {
        SaveLocationRequest {
            display_path: path.to_string(),
            target_kind: TargetKind::LocalFolder,
            display_name: name.to_string(),
            pinned: None,
            default_profile: None,
            default_exclusions: None,
        }
    }

    #[test]
    fn save_list_update_remove_round_trip_persists_across_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OmniSpace");

        let location_id = {
            let s = AppState::new(root.clone()).unwrap();
            let saved = save_location(&s, &request("D:\\Data", "Data")).unwrap();
            assert_eq!(saved.display_path, "D:\\Data");
            assert_eq!(saved.access, LocationAccess::Unknown);
            assert!(saved.last_scanned_at.is_none());

            let listed = list_saved_locations(&s).unwrap();
            assert_eq!(listed.len(), 1);

            let patch = SavedLocationPatch {
                pinned: Some(true),
                ..Default::default()
            };
            let updated = update_saved_location(&s, &saved.location_id, &patch).unwrap();
            assert!(updated.pinned);
            assert_eq!(updated.display_name, "Data", "untouched field kept");
            saved.location_id
        };

        // Reopen over the same root: a second `AppState` sees the same row.
        let s2 = AppState::new(root).unwrap();
        let listed = list_saved_locations(&s2).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].location_id, location_id);
        assert!(listed[0].pinned);

        remove_saved_location(&s2, &location_id).unwrap();
        assert!(list_saved_locations(&s2).unwrap().is_empty());
        // Removing an unknown id succeeds silently.
        remove_saved_location(&s2, &location_id).unwrap();
    }

    #[test]
    fn save_is_an_upsert_keyed_on_path_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let first = save_location(&s, &request("d:\\data", "Data")).unwrap();
        let second = save_location(&s, &request("D:\\Data", "Data (renamed)")).unwrap();
        assert_eq!(first.location_id, second.location_id, "same row reused");
        assert_eq!(second.display_name, "Data (renamed)");
        let listed = list_saved_locations(&s).unwrap();
        assert_eq!(listed.len(), 1, "no UNIQUE-constraint duplicate row");
    }

    #[test]
    fn update_unknown_id_is_location_not_found() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let err = update_saved_location(&s, "missing", &SavedLocationPatch::default()).unwrap_err();
        assert_eq!(err.code, "LOCATION_NOT_FOUND");
        assert_eq!(err.message, "That saved location no longer exists.");
    }

    #[test]
    fn patch_with_absent_fields_leaves_others_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let mut req = request("D:\\Data", "Data");
        req.pinned = Some(true);
        req.default_exclusions = Some(vec!["*.tmp".into()]);
        let saved = save_location(&s, &req).unwrap();

        let patch = SavedLocationPatch {
            display_name: Some("Renamed".into()),
            ..Default::default()
        };
        let updated = update_saved_location(&s, &saved.location_id, &patch).unwrap();
        assert_eq!(updated.display_name, "Renamed");
        assert!(updated.pinned, "untouched field kept");
        assert_eq!(updated.default_exclusions, vec!["*.tmp".to_string()]);
    }

    #[test]
    fn invalid_exclusion_pattern_rejects_the_save() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let mut req = request("D:\\Data", "Data");
        req.default_exclusions = Some(vec!["   ".into()]);
        let err = save_location(&s, &req).unwrap_err();
        assert_eq!(err.code, "INVALID_EXCLUSION");
        assert!(
            list_saved_locations(&s).unwrap().is_empty(),
            "no partial write"
        );
    }

    #[test]
    fn invalid_path_rejects_the_save_with_path_code() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let err = save_location(&s, &request("not a path", "X")).unwrap_err();
        assert!(err.code.starts_with("PATH_"), "{}", err.code);
    }

    #[test]
    fn last_scanned_at_round_trips_as_iso8601_and_is_omitted_when_none() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let saved = save_location(&s, &request("D:\\Data", "Data")).unwrap();
        assert!(saved.last_scanned_at.is_none());
        let json = serde_json::to_value(&saved).unwrap();
        assert!(json.get("lastScannedAt").is_none());

        {
            let catalog = s.catalog.lock().unwrap();
            let mut row = catalog
                .get_saved_location(&saved.location_id)
                .unwrap()
                .unwrap();
            row.last_scanned_at = Some(1_786_797_296_789);
            catalog.upsert_saved_location(&row).unwrap();
        }
        let listed = list_saved_locations(&s).unwrap();
        assert_eq!(
            listed[0].last_scanned_at.as_deref(),
            Some("2026-08-15T12:34:56.789Z")
        );
    }

    #[test]
    fn saved_location_json_is_camel_case() {
        let loc = SavedLocation {
            location_id: "loc-1".into(),
            display_name: "Data".into(),
            display_path: "D:\\Data".into(),
            target_kind: TargetKind::LocalFolder,
            pinned: true,
            default_profile: ScanProfile::Standard,
            default_exclusions: vec!["*.tmp".into()],
            last_scanned_at: Some("2026-08-15T12:34:56.789Z".into()),
            access: LocationAccess::Available,
        };
        let json = serde_json::to_value(&loc).unwrap();
        for key in [
            "locationId",
            "displayName",
            "displayPath",
            "targetKind",
            "pinned",
            "defaultProfile",
            "defaultExclusions",
            "lastScannedAt",
            "access",
        ] {
            assert!(json.get(key).is_some(), "missing {key}");
        }
    }

    #[test]
    fn validate_location_on_bad_syntax_is_an_error() {
        let err = validate_location(&ValidateLocationRequest {
            path: "not a path".into(),
        })
        .unwrap_err();
        assert!(err.code.starts_with("PATH_"), "{}", err.code);
    }

    #[test]
    fn validate_location_on_absent_drive_is_ok_with_unavailable() {
        // Cross-platform-safe: on macOS every drive letter is absent, and on
        // Windows this letter is chosen to be implausible as a real drive.
        let result = validate_location(&ValidateLocationRequest {
            path: "Q:\\".into(),
        })
        .unwrap();
        assert_eq!(result.access, LocationAccess::Unavailable);
        let error = result.error.unwrap();
        assert_eq!(error.code, "DRIVE_NOT_FOUND");
        assert_eq!(error.category, ErrorCategory::Filesystem);
    }

    #[cfg(windows)]
    #[test]
    fn validate_location_on_c_drive_is_available_on_windows() {
        let result = validate_location(&ValidateLocationRequest {
            path: "C:\\".into(),
        })
        .unwrap();
        assert_eq!(result.access, LocationAccess::Available);
    }

    /// `validate_unc` had zero coverage. `\\nonexistent-host-zzz-omnispace\share`
    /// is chosen to never resolve on any test runner. The exact `os_code` is
    /// deliberately not asserted: Windows and the POSIX `raw_os_error()`
    /// macOS/Linux CI produces for the same failure legitimately differ (see
    /// `ErrorCategory::for_os_code`'s doc), so only the platform-independent
    /// shape (not available, error present) is checked here.
    #[test]
    fn validate_location_on_unreachable_unc_host_is_ok_with_unavailable() {
        let result = validate_location(&ValidateLocationRequest {
            path: r"\\nonexistent-host-zzz-omnispace\share".into(),
        })
        .unwrap();
        assert_ne!(result.access, LocationAccess::Available);
        assert!(result.error.is_some());
    }

    fn drive_root_request(name: &str) -> SaveLocationRequest {
        let mut req = request("D:\\", name);
        req.target_kind = TargetKind::LocalVolume;
        req
    }

    fn unc_request(name: &str) -> SaveLocationRequest {
        let mut req = request(r"\\server\share", name);
        req.target_kind = TargetKind::UncPath;
        req
    }

    #[test]
    fn target_kind_matching_parsed_kind_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);

        let folder = save_location(&s, &request("D:\\Data", "Data")).unwrap();
        assert_eq!(folder.target_kind, TargetKind::LocalFolder);

        let volume = save_location(&s, &drive_root_request("Drive")).unwrap();
        assert_eq!(volume.target_kind, TargetKind::LocalVolume);

        let unc = save_location(&s, &unc_request("Share")).unwrap();
        assert_eq!(unc.target_kind, TargetKind::UncPath);
    }

    #[test]
    fn target_kind_mapped_drive_is_accepted_for_any_drive_path() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let mut req = request("D:\\Data", "Data");
        req.target_kind = TargetKind::MappedDrive;
        let saved = save_location(&s, &req).unwrap();
        assert_eq!(saved.target_kind, TargetKind::MappedDrive);
    }

    #[test]
    fn unc_path_claiming_a_drive_kind_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let mut req = unc_request("Share");
        req.target_kind = TargetKind::LocalVolume;
        let err = save_location(&s, &req).unwrap_err();
        assert_eq!(err.code, "LOCATION_KIND_MISMATCH");
        assert!(
            list_saved_locations(&s).unwrap().is_empty(),
            "no partial write"
        );
    }

    #[test]
    fn drive_path_claiming_unc_kind_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let mut req = request("D:\\Data", "Data");
        req.target_kind = TargetKind::UncPath;
        let err = save_location(&s, &req).unwrap_err();
        assert_eq!(err.code, "LOCATION_KIND_MISMATCH");
        assert!(
            list_saved_locations(&s).unwrap().is_empty(),
            "no partial write"
        );
    }

    #[test]
    fn upsert_saved_location_display_path_conflict_maps_to_typed_error() {
        // `find_existing`'s case-insensitive dedup only guards `save_location`
        // within one process (its own doc comment above explains why). To
        // exercise `map_display_path_conflict` we need a *genuine* SQLite
        // UNIQUE violation, which `save_location` cannot itself produce (the
        // exact-match lookup it runs first always resolves to whichever row,
        // if any, already holds the exact bytes about to be written — see
        // `check_target_kind`'s neighbour, `find_existing`). So provoke the
        // failure directly against `CatalogDb`, the same way a second app
        // instance or a hand-edited catalog could, and confirm the mapping
        // turns SQLite's raw failure into `LOCATION_PATH_CONFLICT`.
        let tmp = tempfile::tempdir().unwrap();
        let s = state(&tmp);
        let catalog = s.catalog.lock().unwrap();

        let mut row = SavedLocationRow {
            location_id: "loc-a".into(),
            display_name: "Data".into(),
            display_path: "D:\\Data".into(),
            target_kind: TargetKind::LocalFolder,
            pinned: false,
            default_profile: ScanProfile::Standard,
            default_exclusions: Vec::new(),
            last_scanned_at: None,
            access: LocationAccess::Unknown.as_str().to_string(),
            created_at: 0,
        };
        catalog.upsert_saved_location(&row).unwrap();

        // Different location_id, byte-identical display_path: a real UNIQUE
        // violation on `saved_locations.display_path`, not the
        // case-insensitive one `find_existing` guards against.
        row.location_id = "loc-b".into();
        let raw_err = catalog.upsert_saved_location(&row).unwrap_err();
        assert_eq!(
            raw_err.code, "SQLITE_FAILURE",
            "sanity check: this is CatalogDb's blanket rusqlite -> AppError conversion"
        );

        let mapped = map_display_path_conflict(raw_err, "D:\\Data");
        assert_eq!(mapped.code, "LOCATION_PATH_CONFLICT");
        assert_eq!(mapped.category, ErrorCategory::Validation);
        assert_eq!(mapped.path.as_deref(), Some("D:\\Data"));
    }

    #[test]
    fn generate_location_id_is_stable_and_case_insensitive() {
        assert_eq!(
            generate_location_id("D:\\Data"),
            generate_location_id("d:\\data")
        );
        assert_ne!(
            generate_location_id("D:\\Data"),
            generate_location_id("D:\\Other")
        );
    }
}
