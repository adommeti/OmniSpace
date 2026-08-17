//! `.omniscan` package format (ARCHITECTURE.md §18). Imports are hostile input.
//! Phase 00 defined the manifest DTO and the entry allowlist; this phase adds
//! the writer (`package`), the hostile-input reader (`import`) and the
//! ceilings both enforce (`limits`) (ADR-012).

use serde::{Deserialize, Serialize};

pub mod api;
mod import;
mod limits;
mod package;
pub mod report;
mod service;

pub use api::{ImportExportEvent, ImportExportEventSink, NoopImportExportEvents};
pub use import::{import_package, ImportedScan};
pub use limits::{
    MAX_ARCHIVE_ENTRIES, MAX_CHECKSUMS_BYTES, MAX_COMPRESSED_PACKAGE_BYTES, MAX_MANIFEST_BYTES,
    MAX_SUMMARY_BYTES, MAX_TOTAL_UNCOMPRESSED_BYTES,
};
pub use package::export_scan;
pub use service::ImportExportManager;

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

/// Lower-case hex encoding, shared by the export writer (checksum manifest)
/// and the import reader (checksum verification).
pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // `write!` to a `String` never fails.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_encode_is_lower_case_and_padded() {
        assert_eq!(hex_encode(&[0x00, 0x0f, 0xff]), "000fff");
    }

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
