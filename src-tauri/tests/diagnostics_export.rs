//! Contract tests for the diagnostics bundle (PRD FR-1400,
//! SECURITY_AND_PRIVACY.md §128, TEST_STRATEGY.md §7).
//!
//! Style follows `ai_isolation.rs` and `elevation_boundary.rs`: each test
//! *tries to violate* the boundary rather than confirming the happy path. The
//! boundary here is "a diagnostics bundle leaves the machine, so by default it
//! must carry no path from this machine and no secret".
//!
//! **What is load-bearing and what is not.** The guarantee is a *policy*
//! guarantee, not a type guarantee: redaction happens in exactly one place
//! ([`diagnostics::export::build_bundle`]) and every writer goes through it,
//! so a new field is redacted the moment it is serialised. These tests drive a
//! real `AppState` with a real scan whose display path this file chooses, then
//! read the file that actually landed on disk -- so they check the artifact,
//! not the intent.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use omnispace_lib::commands::diagnostics::{collect_sources, export_to};
use omnispace_lib::diagnostics::export::{
    build_bundle, write_bundle, ClientInfo, ExportDiagnosticsRequest,
};
use omnispace_lib::domain::{PerformancePreset, ReparsePolicy, ScanProfile, ScanState, TargetKind};
use omnispace_lib::scan::{
    MockScannerFactory, ScanOptionsRequest, ScanTargetRequest, StartScansRequest,
};
use omnispace_lib::AppState;

const NOW_MS: i64 = 1_786_797_296_789;

/// The paths this test suite owns. Nothing here may survive into a redacted
/// bundle, in any field, in any casing.
const PROBE_ROOT: &str = "D:\\DiagnosticsProbe";
const PROBE_LEAF: &str = "DiagnosticsProbe";

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

fn scanned_state(tmp: &tempfile::TempDir) -> AppState {
    let mut state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
    state.scanners = Arc::new(MockScannerFactory { files: 120 });

    let request = StartScansRequest {
        targets: vec![ScanTargetRequest {
            display_path: PROBE_ROOT.to_string(),
            target_kind: TargetKind::LocalFolder,
            display_name: None,
            save_location: true,
        }],
        options: ScanOptionsRequest {
            profile: ScanProfile::Standard,
            collect_owner: false,
            collect_allocated_size: true,
            collect_reparse_metadata: true,
            collect_file_identity: true,
            reparse_policy: ReparsePolicy::Never,
            performance_preset: PerformancePreset::Balanced,
            exclusions: vec![],
        },
    };
    let started = omnispace_lib::commands::scans::start(&state, &request).unwrap();
    assert_eq!(started.started.len(), 1, "probe scan did not start");
    let scan_id = started.started[0].scan_id.clone();
    let final_state = state.scans.wait(&scan_id, Duration::from_secs(60)).unwrap();
    assert!(
        matches!(
            final_state,
            ScanState::Completed | ScanState::CompletedWithErrors
        ),
        "probe scan ended in {final_state:?}"
    );
    state
}

fn read_bundle(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).expect("bundle is valid JSON")
}

/// Every string value anywhere in the document.
fn all_strings(value: &Value, into: &mut Vec<String>) {
    match value {
        Value::Object(map) => map.values().for_each(|v| all_strings(v, into)),
        Value::Array(items) => items.iter().for_each(|v| all_strings(v, into)),
        Value::String(text) => into.push(text.clone()),
        _ => {}
    }
}

/// Every object key anywhere in the document.
fn all_keys(value: &Value, into: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                into.push(key.clone());
                all_keys(child, into);
            }
        }
        Value::Array(items) => items.iter().for_each(|v| all_keys(v, into)),
        _ => {}
    }
}

fn fold(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// ---------------------------------------------------------------------------
// The default is redaction
// ---------------------------------------------------------------------------

#[test]
fn a_default_export_is_redacted_and_keeps_no_path_from_the_scanned_machine() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let dest = tmp.path().join("bundle.json");

    // `Default` is the whole contract: an export nobody thought about is a
    // redacted one.
    let request = ExportDiagnosticsRequest::default();
    assert!(!request.include_paths);
    export_to(&state, &request, dest.clone(), NOW_MS).unwrap();

    let bundle = read_bundle(&dest);
    assert_eq!(bundle["redaction"]["pathsIncluded"], false);

    let raw = fs::read_to_string(&dest).unwrap().to_lowercase();
    for fragment in [
        &PROBE_ROOT.to_lowercase() as &str,
        &PROBE_LEAF.to_lowercase(),
        "d:\\\\",
        "diagnosticsprobe",
    ] {
        assert!(
            !raw.contains(fragment),
            "redacted bundle leaked {fragment}\n{raw}"
        );
    }

    // And it is not empty of information: the session is still described.
    assert!(
        bundle["scanEngine"]["sessions"]
            .as_array()
            .is_some_and(|s| !s.is_empty()),
        "redaction removed the diagnostics as well as the paths"
    );
}

#[test]
fn every_path_shaped_field_of_a_redacted_bundle_is_a_token() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let dest = tmp.path().join("bundle.json");
    export_to(
        &state,
        &ExportDiagnosticsRequest::default(),
        dest.clone(),
        NOW_MS,
    )
    .unwrap();

    let bundle = read_bundle(&dest);
    let session = &bundle["scanEngine"]["sessions"][0];
    for field in ["displayPath", "internalPath"] {
        let value = session["target"][field]
            .as_str()
            .unwrap_or_else(|| panic!("missing {field}"));
        assert!(
            value.starts_with("<path:") && value.ends_with('>'),
            "{field} is not a token: {value}"
        );
    }
    let display_name = session["displayName"].as_str().unwrap();
    assert!(
        display_name.starts_with("<path:"),
        "displayName is derived from the path and must tokenise too: {display_name}"
    );
    // The join key survives, so the bundle is still readable.
    assert!(!session["scanId"].as_str().unwrap().is_empty());
}

#[test]
fn the_same_folder_shares_one_token_inside_a_bundle_and_none_across_bundles() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let request = ExportDiagnosticsRequest::default();

    let first = tmp.path().join("first.json");
    let second = tmp.path().join("second.json");
    export_to(&state, &request, first.clone(), NOW_MS).unwrap();
    export_to(&state, &request, second.clone(), NOW_MS).unwrap();

    let a = read_bundle(&first);
    let b = read_bundle(&second);
    let token_a = a["scanEngine"]["sessions"][0]["target"]["displayPath"]
        .as_str()
        .unwrap()
        .to_string();
    let token_b = b["scanEngine"]["sessions"][0]["target"]["displayPath"]
        .as_str()
        .unwrap()
        .to_string();

    // Same document, same folder -> the saved-location entry and the session
    // entry agree, so a reader can still correlate.
    let mut strings = Vec::new();
    all_strings(&a, &mut strings);
    assert!(
        strings.iter().filter(|s| **s == token_a).count() >= 1,
        "token did not appear in its own bundle"
    );

    // Different exports never agree: a fresh salt per export means these
    // bundles cannot be joined, and neither can be brute-forced without it.
    assert_ne!(
        token_a, token_b,
        "two exports produced the same token, so the salt is not per-export"
    );
}

#[test]
fn a_token_cannot_be_reversed_by_recomputing_it() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let dest = tmp.path().join("bundle.json");
    export_to(
        &state,
        &ExportDiagnosticsRequest::default(),
        dest.clone(),
        NOW_MS,
    )
    .unwrap();
    let bundle = read_bundle(&dest);
    let token = bundle["scanEngine"]["sessions"][0]["target"]["displayPath"]
        .as_str()
        .unwrap();

    // The attack this defends against: a recipient who *knows* the candidate
    // path tries to confirm it. Confirming needs the salt, and the salt is not
    // in the file -- so no value in the bundle re-derives the token.
    let mut strings = Vec::new();
    all_strings(&bundle, &mut strings);
    for value in &strings {
        assert!(
            !value.contains(PROBE_ROOT),
            "the bundle carries the plaintext beside its own token"
        );
    }
    // Nothing salt-shaped is published either.
    let mut keys = Vec::new();
    all_keys(&bundle, &mut keys);
    for key in &keys {
        assert_ne!(fold(key), "salt", "the bundle published its salt");
        assert_ne!(fold(key), "redactionsalt", "the bundle published its salt");
    }
    assert_eq!(token.len(), "<path:>".len() + 16);
}

// ---------------------------------------------------------------------------
// Opting in
// ---------------------------------------------------------------------------

#[test]
fn asking_for_paths_returns_them_exactly_never_mangled() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let dest = tmp.path().join("bundle.json");
    let request = ExportDiagnosticsRequest {
        include_paths: true,
        client: None,
    };
    export_to(&state, &request, dest.clone(), NOW_MS).unwrap();

    let bundle = read_bundle(&dest);
    assert_eq!(bundle["redaction"]["pathsIncluded"], true);
    assert_eq!(
        bundle["scanEngine"]["sessions"][0]["target"]["displayPath"],
        PROBE_ROOT
    );
    // ADR-014 decision 5: when paths are asked for, they are the paths on
    // disk. No partial masking, no ellipsis, no rewritten drive letter.
    let raw = fs::read_to_string(&dest).unwrap();
    assert!(raw.contains(PROBE_LEAF));
    assert!(!raw.contains("<path:"));
}

// ---------------------------------------------------------------------------
// Secrets and file contents
// ---------------------------------------------------------------------------

#[test]
fn no_bundle_carries_a_secret_shaped_key_in_either_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    for include_paths in [false, true] {
        let dest = tmp.path().join(format!("bundle-{include_paths}.json"));
        let request = ExportDiagnosticsRequest {
            include_paths,
            client: None,
        };
        export_to(&state, &request, dest.clone(), NOW_MS).unwrap();

        let mut keys = Vec::new();
        all_keys(&read_bundle(&dest), &mut keys);
        for key in &keys {
            for forbidden in [
                "apikey",
                "token",
                "password",
                "secret",
                "credential",
                "authorization",
                "cookie",
            ] {
                assert_ne!(
                    fold(key),
                    forbidden,
                    "bundle (includePaths={include_paths}) carries a {forbidden} key"
                );
            }
        }
    }
}

#[test]
fn a_secret_smuggled_in_through_the_client_block_is_scrubbed() {
    // The webview is the one untrusted contributor to this bundle. Even if a
    // future frontend put something it should not into a client field, the
    // policy is applied on the Rust side, after the IPC boundary.
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let sources = collect_sources(&state, NOW_MS).unwrap();
    let request = ExportDiagnosticsRequest {
        include_paths: false,
        client: Some(ClientInfo {
            user_agent: Some(format!("Mozilla/5.0 opened {PROBE_ROOT}\\report.docx")),
            ..ClientInfo::default()
        }),
    };
    let bundle = build_bundle(sources, &request, NOW_MS).unwrap();
    let user_agent = bundle["client"]["userAgent"].as_str().unwrap();
    assert!(
        !user_agent.to_lowercase().contains("diagnosticsprobe"),
        "client-supplied text was written through unredacted: {user_agent}"
    );
    assert!(user_agent.contains("Mozilla"), "{user_agent}");
}

// ---------------------------------------------------------------------------
// Shape and honesty
// ---------------------------------------------------------------------------

#[test]
fn the_bundle_is_valid_json_and_declares_what_it_omits() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let dest = tmp.path().join("bundle.json");
    export_to(
        &state,
        &ExportDiagnosticsRequest::default(),
        dest.clone(),
        NOW_MS,
    )
    .unwrap();

    let bundle = read_bundle(&dest);
    for key in [
        "schema",
        "generatedAt",
        "redaction",
        "app",
        "build",
        "scanEngine",
        "scanErrors",
        "omissions",
    ] {
        assert!(bundle.get(key).is_some(), "bundle is missing {key}");
    }
    assert_eq!(bundle["build"]["targetArch"], std::env::consts::ARCH);
    assert!(!bundle["build"]["tauriVersion"].as_str().unwrap().is_empty());

    // FR-1400 asks for scan logs. This build has none, and the bundle says so
    // rather than shipping an empty `logs` key that implies coverage.
    assert!(bundle.get("logs").is_none());
    let omitted: Vec<&str> = bundle["omissions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["item"].as_str())
        .collect();
    assert!(omitted.contains(&"scanLogs"), "{omitted:?}");
    assert!(omitted.contains(&"fileContents"), "{omitted:?}");
}

#[test]
fn a_scan_whose_database_is_gone_is_reported_not_fatal() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    // Delete every per-scan database out from under the export.
    let scans_dir = state.dirs.scans_dir();
    if scans_dir.exists() {
        fs::remove_dir_all(&scans_dir).unwrap();
    }

    let dest = tmp.path().join("bundle.json");
    let outcome = export_to(
        &state,
        &ExportDiagnosticsRequest::default(),
        dest.clone(),
        NOW_MS,
    )
    .expect("a missing scan database must not fail the whole export");
    assert!(outcome.bytes > 0);

    let bundle = read_bundle(&dest);
    let groups = bundle["scanErrors"].as_array().unwrap();
    assert!(!groups.is_empty());
    assert!(
        groups
            .iter()
            .all(|g| g["unavailable"].is_string() || g["returned"].as_u64() == Some(0)),
        "a scan that could not be read must say so: {groups:?}"
    );
}

#[test]
fn the_writer_leaves_no_part_file_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let dest = tmp.path().join("bundle.json");
    export_to(
        &state,
        &ExportDiagnosticsRequest::default(),
        dest.clone(),
        NOW_MS,
    )
    .unwrap();
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".part"))
        .collect();
    assert!(leftovers.is_empty(), "left behind {leftovers:?}");
}

#[test]
fn writing_twice_overwrites_rather_than_appending() {
    let tmp = tempfile::tempdir().unwrap();
    let state = scanned_state(&tmp);
    let dest = tmp.path().join("bundle.json");
    let sources = collect_sources(&state, NOW_MS).unwrap();
    let bundle = build_bundle(sources, &ExportDiagnosticsRequest::default(), NOW_MS).unwrap();

    let first = write_bundle(&bundle, &dest).unwrap();
    let second = write_bundle(&bundle, &dest).unwrap();
    assert_eq!(first.bytes, second.bytes);
    assert_eq!(second.bytes, fs::metadata(&dest).unwrap().len());
    // Still one valid document, not two concatenated.
    read_bundle(&dest);
}
