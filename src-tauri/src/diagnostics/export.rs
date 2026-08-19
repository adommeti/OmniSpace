//! The diagnostics bundle: what goes in it, what deliberately does not, and
//! how it reaches disk (PRD FR-1400, ADR-012 decisions 7 and 9).
//!
//! One JSON document, written through `<dest>.part` + rename so a cancelled or
//! crashed export never leaves a half-written file behind that looks complete.
//!
//! ## Honesty about coverage
//!
//! FR-1400 asks for application version, Tauri/Rust/frontend versions, OS
//! version and architecture, scan logs, errors by path and code, and an
//! exportable bundle that excludes API keys and file contents. Everything this
//! build can truthfully produce is here; everything it cannot is named in
//! [`DiagnosticsBundle::omissions`], *inside the bundle*, rather than shipped
//! as an empty key that implies coverage. Today that is scan logs (this build
//! has no logging subsystem at all) and the OS build number (reading it needs
//! a platform call this crate does not make, `unsafe_code = "deny"`).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::diagnostics::redact::{sanitize_text, PathRedactor, RedactionSalt};
use crate::diagnostics::{app_info, AppInfo, ScanDiagnostics};
use crate::error::{AppError, AppResult, ErrorCategory};
use crate::import_export::api::ExportOutcome;
use crate::query::ScanErrorEntry;
use crate::scan::time::iso8601_utc;

/// Bumped when the shape below changes in a way a reader must notice.
pub const BUNDLE_SCHEMA: &str = "omnispace.diagnostics/1";

/// Scans whose errors are sampled into one bundle.
pub const MAX_SCANS_IN_BUNDLE: usize = 25;

/// Error rows sampled per scan. The bundle is meant to be pasteable into a
/// ticket, not a second copy of the scan index.
pub const MAX_ERRORS_PER_SCAN: u32 = 100;

/// Longest OS/provider-supplied message copied in, before redaction.
const MAX_MESSAGE_CHARS: usize = 400;

/// Longest client-supplied string copied in. The webview's user agent is the
/// long one and is comfortably inside this.
const MAX_CLIENT_FIELD_CHARS: usize = 300;

// ---------------------------------------------------------------------------
// Request
// ---------------------------------------------------------------------------

/// What the frontend knows about itself that Rust cannot see: the webview
/// build, the React runtime and the locale. Every field is untrusted input
/// from the webview and is sanitised before it is written
/// ([`ClientInfo::sanitized`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub react_version: Option<String>,
    /// `navigator.userAgent` -- this is how the WebView2/WKWebView build
    /// number reaches the bundle, and it is the closest thing to a
    /// "frontend version" that exists at runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locale: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<String>,
    /// `"tauri"` or `"mock"` -- which backend the window was talking to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_kind: Option<String>,
}

impl ClientInfo {
    fn sanitized(self) -> Self {
        fn clean(value: Option<String>) -> Option<String> {
            let cleaned =
                sanitize_text(value.as_deref().unwrap_or_default(), MAX_CLIENT_FIELD_CHARS);
            (!cleaned.is_empty()).then_some(cleaned)
        }
        Self {
            react_version: clean(self.react_version),
            user_agent: clean(self.user_agent),
            locale: clean(self.locale),
            time_zone: clean(self.time_zone),
            viewport: clean(self.viewport),
            backend_kind: clean(self.backend_kind),
        }
    }
}

/// `export_diagnostics`'s argument.
///
/// `include_paths` defaults to `false`, and that default is the whole point:
/// an export the user has not thought about is a redacted one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportDiagnosticsRequest {
    #[serde(default)]
    pub include_paths: bool,
    #[serde(default)]
    pub client: Option<ClientInfo>,
}

// ---------------------------------------------------------------------------
// Bundle shape
// ---------------------------------------------------------------------------

/// States the policy this file was written under, so a reader never has to
/// guess whether a missing path means "clean machine" or "redacted".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactionInfo {
    pub paths_included: bool,
    pub policy: String,
}

impl RedactionInfo {
    fn for_mode(paths_included: bool) -> Self {
        let policy = if paths_included {
            "Paths are included exactly as they are on disk, because the export \
             was requested with paths. Nothing here has been rewritten."
                .to_string()
        } else {
            "Every path and path-derived name is replaced by an opaque token. \
             Tokens come from a random salt generated for this export and never \
             written to this file, so the same folder shares one token \
             throughout this bundle and matches nothing in any other bundle, \
             and no token can be turned back into a path."
                .to_string()
        };
        Self {
            paths_included,
            policy,
        }
    }
}

/// Versions and target facts that are knowable at compile time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildInfo {
    pub app_version: String,
    pub tauri_version: String,
    /// Present only for a rustup-driven build, which is every build of this
    /// repository (`rust-toolchain.toml`, ADR-011) but is not guaranteed for a
    /// packager compiling with a bare `rustc`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rust_toolchain: Option<String>,
    pub target_os: String,
    pub target_arch: String,
    pub target_family: String,
    pub target_pointer_width: String,
    pub debug_build: bool,
}

pub fn build_info() -> BuildInfo {
    BuildInfo {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        tauri_version: tauri::VERSION.to_string(),
        rust_toolchain: option_env!("RUSTUP_TOOLCHAIN").map(str::to_string),
        target_os: std::env::consts::OS.to_string(),
        target_arch: std::env::consts::ARCH.to_string(),
        target_family: std::env::consts::FAMILY.to_string(),
        target_pointer_width: usize::BITS.to_string(),
        debug_build: cfg!(debug_assertions),
    }
}

/// One `scan_errors` row, trimmed to what a diagnosis needs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticScanError {
    /// Verbatim or tokenised, per the export's policy.
    pub path: String,
    pub phase: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub os_code: Option<i32>,
    pub message: String,
}

impl From<ScanErrorEntry> for DiagnosticScanError {
    fn from(entry: ScanErrorEntry) -> Self {
        Self {
            path: entry.path,
            phase: entry.phase,
            os_code: entry.os_code,
            message: sanitize_text(&entry.message, MAX_MESSAGE_CHARS),
        }
    }
}

/// "Errors by path and code" (FR-1400) for one scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticScanErrors {
    pub scan_id: String,
    pub display_name: String,
    /// Total rows the scan recorded, when the query could say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    pub returned: usize,
    /// More rows exist than [`MAX_ERRORS_PER_SCAN`] allowed in.
    pub truncated: bool,
    /// The error code that stopped this scan's rows being read at all. A scan
    /// whose database has been deleted must not fail the whole export.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unavailable: Option<String>,
    pub entries: Vec<DiagnosticScanError>,
}

/// Something FR-1400 asks for that this build cannot honestly supply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Omission {
    pub item: String,
    pub reason: String,
}

fn known_omissions() -> Vec<Omission> {
    vec![
        Omission {
            item: "scanLogs".to_string(),
            reason: "This build has no logging subsystem. Nothing has ever written a log \
                     file, so there are no scan logs to include and an empty key here would \
                     imply coverage that does not exist. Scan outcomes are represented by \
                     the counters and error rows in this bundle instead."
                .to_string(),
        },
        Omission {
            item: "osVersion".to_string(),
            reason: "The operating system build number needs a platform call this crate \
                     does not make; unsafe code is denied outside a small reviewed set of \
                     files. Operating system name, architecture, family and pointer width \
                     are reported under build."
                .to_string(),
        },
        Omission {
            item: "fileContents".to_string(),
            reason: "Excluded by design and by construction: no component that can read a \
                     file body contributes to this bundle."
                .to_string(),
        },
        Omission {
            item: "credentials".to_string(),
            reason: "Excluded by design and by construction: the API key lives in the OS \
                     credential store and no type reachable from here can read it."
                .to_string(),
        },
    ]
}

/// The document written to disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsBundle {
    pub schema: String,
    /// ISO-8601 UTC, from the caller's clock (no `SystemTime::now()` in here).
    pub generated_at: String,
    pub redaction: RedactionInfo,
    pub app: AppInfo,
    pub build: BuildInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<ClientInfo>,
    pub scan_engine: ScanDiagnostics,
    pub scan_errors: Vec<DiagnosticScanErrors>,
    pub omissions: Vec<Omission>,
}

/// Everything the bundle is assembled from. Collected by the command layer so
/// that this module stays testable without an `AppState` or a Tauri runtime.
#[derive(Debug, Clone)]
pub struct BundleSources {
    pub scan_engine: ScanDiagnostics,
    pub scan_errors: Vec<DiagnosticScanErrors>,
}

/// Assemble and redact. The returned `Value` is what gets written -- redaction
/// happens here, not at the writer, so there is exactly one place where an
/// un-redacted bundle could escape and it is this function's return value.
pub fn build_bundle(
    sources: BundleSources,
    request: &ExportDiagnosticsRequest,
    now_ms: i64,
) -> AppResult<Value> {
    let bundle = DiagnosticsBundle {
        schema: BUNDLE_SCHEMA.to_string(),
        generated_at: iso8601_utc(now_ms),
        redaction: RedactionInfo::for_mode(request.include_paths),
        app: app_info(),
        build: build_info(),
        client: request.client.clone().map(ClientInfo::sanitized),
        scan_engine: sources.scan_engine,
        scan_errors: sources.scan_errors,
        omissions: known_omissions(),
    };

    let mut value = serde_json::to_value(&bundle).map_err(|e| {
        AppError::internal(
            "DIAGNOSTICS_SERIALIZE_FAILED",
            "Could not assemble the diagnostics bundle",
        )
        .with_details(e.to_string())
    })?;

    let mut redactor = if request.include_paths {
        PathRedactor::verbatim()
    } else {
        PathRedactor::redacting(RedactionSalt::random())
    };
    redactor.scrub(&mut value);
    Ok(value)
}

// ---------------------------------------------------------------------------
// Atomic write (ADR-012 decision 9)
// ---------------------------------------------------------------------------

/// Removes the partial file unless [`Self::mark_finished`] ran first. Mirrors
/// `import_export::report`'s guard; replicated rather than shared because that
/// module's helper is crate-private to it.
struct PartFileGuard {
    path: PathBuf,
    finished: bool,
}

impl PartFileGuard {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            finished: false,
        }
    }

    fn mark_finished(&mut self) {
        self.finished = true;
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if !self.finished {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut raw = dest.as_os_str().to_owned();
    raw.push(".part");
    PathBuf::from(raw)
}

fn write_error(err: &std::io::Error) -> AppError {
    AppError::new(
        ErrorCategory::Filesystem,
        "DIAGNOSTICS_EXPORT_FAILED",
        "Could not write the diagnostics bundle",
    )
    .with_details(err.to_string())
}

/// Write `bundle` to `dest` via `<dest>.part` + rename.
pub fn write_bundle(bundle: &Value, dest: &Path) -> AppResult<ExportOutcome> {
    let bytes = serde_json::to_vec_pretty(bundle).map_err(|e| {
        AppError::internal(
            "DIAGNOSTICS_SERIALIZE_FAILED",
            "Could not serialise the diagnostics bundle",
        )
        .with_details(e.to_string())
    })?;

    let part = part_path_for(dest);
    let mut guard = PartFileGuard::new(part.clone());
    {
        let mut file = fs::File::create(&part).map_err(|e| write_error(&e))?;
        file.write_all(&bytes).map_err(|e| write_error(&e))?;
        file.flush().map_err(|e| write_error(&e))?;
        file.sync_all().map_err(|e| write_error(&e))?;
    }
    fs::rename(&part, dest).map_err(|e| write_error(&e))?;
    guard.mark_finished();

    Ok(ExportOutcome {
        path: dest.to_string_lossy().into_owned(),
        bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
    })
}

/// `omnispace-diagnostics-20260817-192233.json`.
pub fn default_file_name(now_ms: i64) -> String {
    let digits: String = iso8601_utc(now_ms)
        .chars()
        .filter(char::is_ascii_digit)
        .take(14)
        .collect();
    let (date, time) = digits.split_at(digits.len().min(8));
    format!("omnispace-diagnostics-{date}-{time}.json")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::diagnostics::scan_diagnostics;

    const NOW_MS: i64 = 1_786_797_296_789;

    fn sources() -> BundleSources {
        let tmp = tempfile::tempdir().unwrap();
        let state = crate::AppState::new(tmp.path().join("OmniSpace")).unwrap();
        BundleSources {
            scan_engine: scan_diagnostics(&state.scans, NOW_MS),
            scan_errors: vec![DiagnosticScanErrors {
                scan_id: "scan-1".to_string(),
                display_name: "Payroll (D:)".to_string(),
                total: Some(3),
                returned: 1,
                truncated: false,
                unavailable: None,
                entries: vec![DiagnosticScanError {
                    path: "D:\\Finance\\Payroll".to_string(),
                    phase: "enumerate".to_string(),
                    os_code: Some(5),
                    message: "Access is denied. (os error 5) at D:\\Finance\\Payroll".to_string(),
                }],
            }],
        }
    }

    /// Every object key in the document, so the secret check can look at keys
    /// rather than at prose. The bundle legitimately uses the *word* "token"
    /// to explain what a `<path:…>` token is; a `token` **key** would be the
    /// actual problem.
    fn all_keys(value: &Value, into: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    into.push(key.clone());
                    all_keys(child, into);
                }
            }
            Value::Array(items) => items.iter().for_each(|item| all_keys(item, into)),
            _ => {}
        }
    }

    #[test]
    fn a_redacted_bundle_keeps_no_path_and_no_secret() {
        let request = ExportDiagnosticsRequest::default();
        assert!(!request.include_paths, "redaction must be the default");
        let value = build_bundle(sources(), &request, NOW_MS).unwrap();
        let json = serde_json::to_string(&value).unwrap();
        for fragment in ["Finance", "Payroll", "D:\\\\", "d:\\\\"] {
            assert!(!json.contains(fragment), "leaked {fragment}: {json}");
        }

        let mut keys = Vec::new();
        all_keys(&value, &mut keys);
        for key in &keys {
            let folded: String = key
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect();
            for secret in ["password", "token", "apikey", "secret", "credential"] {
                assert!(folded != secret, "bundle carries a {secret} key");
            }
        }

        assert!(json.contains("<path:"));
        assert_eq!(value["redaction"]["pathsIncluded"], false);
    }

    #[test]
    fn an_unredacted_bundle_keeps_paths_exactly() {
        let request = ExportDiagnosticsRequest {
            include_paths: true,
            client: None,
        };
        let value = build_bundle(sources(), &request, NOW_MS).unwrap();
        assert_eq!(
            value["scanErrors"][0]["entries"][0]["path"],
            "D:\\Finance\\Payroll"
        );
        assert_eq!(value["scanErrors"][0]["displayName"], "Payroll (D:)");
        assert_eq!(value["redaction"]["pathsIncluded"], true);
    }

    #[test]
    fn the_bundle_names_what_it_cannot_provide() {
        let value = build_bundle(sources(), &ExportDiagnosticsRequest::default(), NOW_MS).unwrap();
        let items: Vec<String> = value["omissions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|o| o["item"].as_str().map(str::to_string))
            .collect();
        assert!(items.contains(&"scanLogs".to_string()));
        // And no key that would imply logs exist.
        assert!(value.get("logs").is_none());
    }

    #[test]
    fn build_info_reports_versions_and_target() {
        let info = build_info();
        assert!(!info.tauri_version.is_empty());
        assert_eq!(info.target_os, std::env::consts::OS);
        assert_eq!(info.target_arch, std::env::consts::ARCH);
    }

    #[test]
    fn client_info_is_sanitised_before_it_lands() {
        let request = ExportDiagnosticsRequest {
            include_paths: false,
            client: Some(ClientInfo {
                user_agent: Some("Mozilla/5.0\n\n  (Macintosh)".to_string()),
                react_version: Some(String::new()),
                ..ClientInfo::default()
            }),
        };
        let value = build_bundle(sources(), &request, NOW_MS).unwrap();
        assert_eq!(value["client"]["userAgent"], "Mozilla/5.0 (Macintosh)");
        assert!(value["client"].get("reactVersion").is_none());
    }

    #[test]
    fn writing_is_atomic_and_leaves_no_part_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("bundle.json");
        let value = build_bundle(sources(), &ExportDiagnosticsRequest::default(), NOW_MS).unwrap();
        let outcome = write_bundle(&value, &dest).unwrap();
        assert!(dest.exists());
        assert!(!part_path_for(&dest).exists());
        assert_eq!(outcome.bytes, fs::metadata(&dest).unwrap().len());
        let reread: Value = serde_json::from_slice(&fs::read(&dest).unwrap()).unwrap();
        assert_eq!(reread["schema"], BUNDLE_SCHEMA);
    }

    #[test]
    fn a_failed_write_removes_the_partial_file() {
        let tmp = tempfile::tempdir().unwrap();
        // A destination inside a directory that does not exist: `create`
        // fails, and the guard must not leave anything behind.
        let dest = tmp.path().join("missing").join("bundle.json");
        let value = build_bundle(sources(), &ExportDiagnosticsRequest::default(), NOW_MS).unwrap();
        assert_eq!(
            write_bundle(&value, &dest).unwrap_err().code,
            "DIAGNOSTICS_EXPORT_FAILED"
        );
        assert!(!part_path_for(&dest).exists());
    }

    #[test]
    fn the_default_file_name_is_timestamped() {
        assert_eq!(
            default_file_name(NOW_MS),
            "omnispace-diagnostics-20260815-123456.json"
        );
    }
}
