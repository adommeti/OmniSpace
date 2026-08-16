//! Locations domain: what the user may point a scan at, and what we already
//! know about those targets.
//!
//! Three concerns, deliberately separate:
//!
//! * [`path`] — syntactic parsing/classification of a Windows path. Pure, and
//!   the only place that decides whether something is a drive path, a folder,
//!   a mapped drive or a UNC share.
//! * [`volumes`] — enumeration of logical drives. Real Win32 on Windows, an
//!   honest "unsupported here" everywhere else (ADR-005).
//! * [`saved`] — the user's saved locations, persisted in the catalog DB.
//!
//! Nothing here mutates the filesystem, and probing a location never collects
//! or stores credentials: reachability is observed with the caller's own
//! Windows identity and only the outcome is reported.

pub mod path;
pub mod saved;
pub mod volumes;

use serde::{Deserialize, Serialize};

use crate::domain::TargetKind;
use crate::error::AppError;

pub use path::{parse_location, ParsedLocation};
pub use saved::{
    list_saved_locations, remove_saved_location, save_location, update_saved_location,
    validate_location, SaveLocationRequest, SavedLocation, SavedLocationPatch,
};
pub use volumes::{list_volumes, volume_for_letter, VolumeInfo, VolumeKind};

/// Accessibility of a location as last observed. Mirrors the TypeScript
/// `LocationAccess` in `src/lib/tauri/dto/locations.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LocationAccess {
    Available,
    Unavailable,
    Denied,
    #[default]
    Unknown,
}

impl LocationAccess {
    /// Storage form for the catalog `saved_locations.access` column.
    pub fn as_str(self) -> &'static str {
        match self {
            LocationAccess::Available => "available",
            LocationAccess::Unavailable => "unavailable",
            LocationAccess::Denied => "denied",
            LocationAccess::Unknown => "unknown",
        }
    }

    /// Parse a stored value; anything unrecognised degrades to `Unknown`
    /// rather than failing a row decode.
    pub fn from_str_lossy(raw: &str) -> Self {
        match raw {
            "available" => LocationAccess::Available,
            "unavailable" => LocationAccess::Unavailable,
            "denied" => LocationAccess::Denied,
            _ => LocationAccess::Unknown,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidateLocationRequest {
    pub path: String,
}

/// Result of `validate_location` (PRD FR-102). A best-effort probe: `error`
/// carries why a path could not be reached, and is never a hard command
/// failure — an unreachable path is a legitimate answer, not a crash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocationValidation {
    /// Path as normalised by the backend (display form, no `\\?\` prefix).
    pub display_path: String,
    pub target_kind: TargetKind,
    pub access: LocationAccess,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystem: Option<String>,
    pub capacity_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    /// ISO-8601 timestamp of the probe.
    pub checked_at: String,
    /// Non-blocking notes, e.g. "administrative share".
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AppError>,
}
