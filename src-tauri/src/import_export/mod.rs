//! `.omniscan` package format (ARCHITECTURE.md §18). Imports are hostile input.
//! Phase 00 defines the manifest DTO and the entry allowlist only.

use serde::{Deserialize, Serialize};

pub const FORMAT_NAME: &str = "omniscan";
pub const FORMAT_VERSION: u32 = 1;

/// Only these archive entry names are permitted; anything else is rejected.
pub const ALLOWED_ENTRIES: &[&str] =
    &["manifest.json", "scan.db", "summary.json", "checksums.json"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OmniscanManifest {
    pub format: String,
    pub format_version: u32,
    pub app_version: String,
    pub scan_id: String,
    pub exported_at: String,
    pub root_display_path: String,
    pub state: String,
    pub db_schema_version: u32,
}

/// True when `name` is exactly one of the allowlisted entries (no directories,
/// no absolute paths, no traversal).
pub fn is_allowed_entry(name: &str) -> bool {
    ALLOWED_ENTRIES.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_rejects_traversal_and_unknown_names() {
        assert!(is_allowed_entry("manifest.json"));
        assert!(is_allowed_entry("scan.db"));
        for bad in [
            "../manifest.json",
            "/scan.db",
            "C:\\scan.db",
            "sub/scan.db",
            "MANIFEST.JSON",
            "",
        ] {
            assert!(!is_allowed_entry(bad), "{bad:?} must be rejected");
        }
    }
}
