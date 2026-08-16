//! Windows-only integration tests for the production enumerator
//! (Phase 05 acceptance). Every test builds a deterministic sandbox tree in a
//! temp directory and compares the scanner's output with the manifest it
//! generated. Nothing here runs on macOS/Linux — see the fake-lister unit
//! tests in `src/scan/windows/enumerate.rs` for the platform-neutral walker.
//!
//! Environment knobs:
//! * `OMNISPACE_TEST_UNC_ROOT` — a UNC path readable by the test user; when
//!   unset the test tries `\\localhost\<drive>$\<sandbox>` (needs admin) and
//!   otherwise reports itself as skipped.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;

use omnispace_lib::db::{AppDirs, CatalogDb};
use omnispace_lib::domain::{
    CancellationToken, ObjectType, ScanOptions, ScanProfile, ScanState, ScanTarget, TargetKind,
};
use omnispace_lib::fixtures::CollectingSink;
use omnispace_lib::query::{QueryService, SqliteQueryService};
use omnispace_lib::scan::windows::{EnumeratorConfig, Win32Lister, WindowsDirectoryScanner};
use omnispace_lib::scan::{
    NoopEvents, ScanFailure, ScanManager, ScanResourceConfig, Scanner, StartScan,
};

const WAIT: Duration = Duration::from_secs(120);

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Manifest {
    files: u64,
    dirs: u64, // excluding the root
    bytes: u64,
    /// Display paths of every created object (relative to the sandbox root).
    rel_paths: Vec<String>,
}

struct Sandbox {
    _tmp: TempDir,
    root: PathBuf,
    manifest: Manifest,
}

impl Sandbox {
    fn display_root(&self) -> String {
        self.root.to_string_lossy().to_string()
    }

    fn target(&self) -> ScanTarget {
        let display = self.display_root();
        ScanTarget {
            internal_path: omnispace_lib::scan::api::internal_path_for(&display),
            display_path: display,
            target_kind: TargetKind::LocalFolder,
            scan_profile: ScanProfile::Standard,
        }
    }
}

/// `\\?\`-prefixed version of a path so std never trips over MAX_PATH.
fn verbatim(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s.starts_with("\\\\?\\") {
        path.to_path_buf()
    } else {
        PathBuf::from(format!("\\\\?\\{s}"))
    }
}

fn write_file(manifest: &mut Manifest, root: &Path, rel: &str, size: usize) {
    let path = verbatim(&root.join(rel));
    fs::write(&path, vec![0xA5u8; size]).unwrap();
    manifest.files += 1;
    manifest.bytes += size as u64;
    manifest.rel_paths.push(rel.to_string());
}

fn make_dir(manifest: &mut Manifest, root: &Path, rel: &str) {
    fs::create_dir(verbatim(&root.join(rel))).unwrap();
    manifest.dirs += 1;
    manifest.rel_paths.push(rel.to_string());
}

/// Deterministic tree: `dirs` × `files_per_dir` sized files, Unicode names,
/// zero-byte files, and one nested chain.
fn sandbox(dirs: usize, files_per_dir: usize) -> Sandbox {
    let tmp = tempfile::Builder::new()
        .prefix("omnispace-scan-")
        .tempdir()
        .unwrap();
    // Canonical, un-shortened root (temp paths can contain 8.3 names).
    let root = fs::canonicalize(tmp.path()).unwrap();
    let root = PathBuf::from(
        root.to_string_lossy()
            .trim_start_matches("\\\\?\\")
            .to_string(),
    );
    let mut m = Manifest::default();
    for d in 0..dirs {
        let dir = format!("dir-{d:03}");
        make_dir(&mut m, &root, &dir);
        for f in 0..files_per_dir {
            write_file(
                &mut m,
                &root,
                &format!("{dir}\\file-{f:03}.bin"),
                (d * 7 + f * 13) % 4_096,
            );
        }
    }
    write_file(&mut m, &root, "readme.txt", 17);
    write_file(&mut m, &root, "empty.dat", 0);
    make_dir(&mut m, &root, "Ünïcödé 文件夹 🚀");
    write_file(&mut m, &root, "Ünïcödé 文件夹 🚀\\файл.txt", 99);
    make_dir(&mut m, &root, "nested");
    make_dir(&mut m, &root, "nested\\a");
    make_dir(&mut m, &root, "nested\\a\\b");
    write_file(&mut m, &root, "nested\\a\\b\\leaf.bin", 1_234);
    Sandbox {
        _tmp: tmp,
        root,
        manifest: m,
    }
}

fn scanner() -> WindowsDirectoryScanner<Win32Lister> {
    WindowsDirectoryScanner::new(EnumeratorConfig::default())
}

fn options(workers: usize) -> ScanOptions {
    ScanOptions {
        worker_budget: workers,
        batch_size: 500,
        ..ScanOptions::default()
    }
}

fn scan(
    sb: &Sandbox,
    opts: &ScanOptions,
) -> (
    Result<omnispace_lib::scan::ScanOutcome, ScanFailure>,
    CollectingSink,
) {
    let mut sink = CollectingSink::default();
    let result = scanner().scan(&sb.target(), opts, &mut sink, &CancellationToken::new());
    (result, sink)
}

fn assert_matches_manifest(
    sb: &Sandbox,
    sink: &CollectingSink,
    outcome: &omnispace_lib::scan::ScanOutcome,
) {
    let m = &sb.manifest;
    assert_eq!(outcome.files_seen, m.files, "files");
    assert_eq!(outcome.folders_seen, m.dirs + 1, "folders incl. root");
    assert_eq!(outcome.logical_bytes, m.bytes, "logical bytes");
    assert_eq!(sink.records.len() as u64, m.files + m.dirs + 1);

    let root_display = sb.display_root();
    let expected: HashSet<String> = m
        .rel_paths
        .iter()
        .map(|rel| format!("{root_display}\\{rel}"))
        .chain(std::iter::once(root_display.clone()))
        .collect();
    let actual: HashSet<String> = sink
        .records
        .iter()
        .map(|r| r.display_path.clone())
        .collect();
    assert_eq!(actual, expected, "display paths");

    for r in &sink.records {
        assert!(r.modified_at.is_some(), "{}: modified_at", r.display_path);
        assert!(r.created_at.is_some(), "{}: created_at", r.display_path);
        let attrs = r.attributes.expect("attributes");
        match r.object_type {
            ObjectType::Directory => assert!(attrs & 0x10 != 0),
            ObjectType::File => {
                assert!(attrs & 0x10 == 0);
                let on_disk = fs::metadata(verbatim(Path::new(&r.display_path)))
                    .unwrap()
                    .len();
                assert_eq!(r.logical_size, on_disk, "{}", r.display_path);
            }
            other => panic!("unexpected {other:?} at {}", r.display_path),
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn known_fixture_counts_and_totals_match() {
    let sb = sandbox(12, 25);
    let (result, sink) = scan(&sb, &options(4));
    let outcome = result.expect("scan ok");
    assert_eq!(outcome.errors, 0, "{:?}", sink.errors);
    assert_matches_manifest(&sb, &sink, &outcome);

    // Single worker yields the same set.
    let (result1, sink1) = scan(&sb, &options(1));
    assert_eq!(result1.unwrap(), outcome);
    let a: HashSet<_> = sink
        .records
        .iter()
        .map(|r| r.display_path.clone())
        .collect();
    let b: HashSet<_> = sink1
        .records
        .iter()
        .map(|r| r.display_path.clone())
        .collect();
    assert_eq!(a, b);
}

#[test]
fn volume_root_style_target_with_trailing_separator_works() {
    // `D:\`-style targets keep their trailing separator; ensure joins are clean.
    let sb = sandbox(1, 2);
    let display = format!("{}\\", sb.display_root());
    let target = ScanTarget {
        internal_path: omnispace_lib::scan::api::internal_path_for(&display),
        display_path: display.clone(),
        target_kind: TargetKind::LocalFolder,
        scan_profile: ScanProfile::Quick,
    };
    let mut sink = CollectingSink::default();
    let outcome = scanner()
        .scan(&target, &options(2), &mut sink, &CancellationToken::new())
        .unwrap();
    assert_eq!(outcome.files_seen, sb.manifest.files);
    assert!(sink
        .records
        .iter()
        .all(|r| !r.display_path.contains("\\\\") || r.display_path.starts_with("\\\\")));
    assert!(sink
        .records
        .iter()
        .any(|r| r.display_path == format!("{display}readme.txt")));
}

#[test]
fn long_paths_beyond_max_path_are_enumerated() {
    let sb = sandbox(1, 1);
    let mut rel = String::new();
    for i in 0..12 {
        let seg = format!("very-long-directory-name-number-{i:02}-xxxxxxxxxx");
        rel = if rel.is_empty() {
            seg
        } else {
            format!("{rel}\\{seg}")
        };
        fs::create_dir(verbatim(&sb.root.join(&rel))).unwrap();
    }
    let leaf_rel = format!("{rel}\\leaf-with-a-long-name.bin");
    fs::write(verbatim(&sb.root.join(&leaf_rel)), vec![1u8; 321]).unwrap();
    let leaf_display = format!("{}\\{leaf_rel}", sb.display_root());
    assert!(
        leaf_display.len() > 260,
        "fixture must exceed MAX_PATH: {}",
        leaf_display.len()
    );

    let (result, sink) = scan(&sb, &options(3));
    let outcome = result.unwrap();
    assert_eq!(outcome.errors, 0, "{:?}", sink.errors);
    assert_eq!(outcome.files_seen, sb.manifest.files + 1);
    assert_eq!(outcome.folders_seen, sb.manifest.dirs + 1 + 12);
    let leaf = sink
        .records
        .iter()
        .find(|r| r.display_path == leaf_display)
        .expect("leaf beyond MAX_PATH enumerated");
    assert_eq!(leaf.logical_size, 321);
    assert_eq!(leaf.depth, 13);
}

/// Removes the deny ACE again so the temp dir can be deleted.
struct AclGuard {
    path: PathBuf,
    user: String,
}

impl Drop for AclGuard {
    fn drop(&mut self) {
        let _ = Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg(&self.user)
            .output();
    }
}

fn deny_listing(path: &Path) -> Option<AclGuard> {
    let user = std::env::var("USERNAME").ok()?;
    // Deny "read data / list directory" for the current user only.
    let out = Command::new("icacls")
        .arg(path)
        .arg("/deny")
        .arg(format!("{user}:(RD)"))
        .output()
        .ok()?;
    if !out.status.success() {
        eprintln!(
            "icacls failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        return None;
    }
    Some(AclGuard {
        path: path.to_path_buf(),
        user,
    })
}

#[test]
fn partial_permission_failure_is_preserved_and_scan_continues() {
    let sb = sandbox(4, 5);
    let denied_rel = "dir-002";
    let denied = sb.root.join(denied_rel);
    let Some(_guard) = deny_listing(&denied) else {
        eprintln!("SKIP: cannot change ACLs in this environment");
        return;
    };
    // Sanity: the OS really refuses us now.
    assert!(
        fs::read_dir(&denied).is_err(),
        "ACL deny did not take effect"
    );

    let (result, sink) = scan(&sb, &options(4));
    let outcome = result.expect("partial failure must not fail the scan");
    assert_eq!(outcome.errors, 1, "{:?}", sink.errors);
    let err = &sink.errors[0];
    assert_eq!(err.os_code, Some(5), "ERROR_ACCESS_DENIED: {err:?}");
    assert_eq!(err.path, format!("{}\\{denied_rel}", sb.display_root()));
    let denied_record = sink
        .records
        .iter()
        .find(|r| r.name == denied_rel)
        .expect("denied dir still recorded");
    assert_eq!(err.node_id, Some(denied_record.node_id));
    // 5 files under the denied dir are missing, everything else is present.
    assert_eq!(outcome.files_seen, sb.manifest.files - 5);
    assert_eq!(outcome.folders_seen, sb.manifest.dirs + 1);
}

#[test]
fn root_that_cannot_be_opened_fails_typed() {
    let missing = ScanTarget {
        display_path: "C:\\omnispace-definitely-missing-\u{1F680}".into(),
        internal_path: "\\\\?\\C:\\omnispace-definitely-missing-\u{1F680}".into(),
        target_kind: TargetKind::LocalFolder,
        scan_profile: ScanProfile::Quick,
    };
    let mut sink = CollectingSink::default();
    let result = scanner().scan(&missing, &options(1), &mut sink, &CancellationToken::new());
    match result {
        Err(ScanFailure::RootInaccessible(err)) => {
            assert_eq!(err.code, "SCAN_ROOT_INACCESSIBLE");
            assert!(matches!(err.os_code, Some(2) | Some(3)), "{err:?}");
        }
        other => panic!("expected RootInaccessible, got {other:?}"),
    }
    assert!(sink.records.is_empty());
}

#[test]
fn junctions_are_recorded_and_not_followed_by_default() {
    let sb = sandbox(2, 3);
    let target_dir = sb.root.join("dir-000");
    let junction = sb.root.join("junction-to-dir-000");
    let out = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&target_dir)
        .output()
        .unwrap();
    if !out.status.success() {
        eprintln!(
            "SKIP: mklink /J failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    let (result, sink) = scan(&sb, &options(2));
    let outcome = result.unwrap();
    assert_eq!(outcome.errors, 0, "{:?}", sink.errors);
    let j = sink
        .records
        .iter()
        .find(|r| r.name == "junction-to-dir-000")
        .expect("junction recorded");
    assert_eq!(j.object_type, ObjectType::ReparsePoint);
    assert_eq!(
        j.reparse_tag,
        Some(0xA000_0003),
        "IO_REPARSE_TAG_MOUNT_POINT"
    );
    assert!(
        !sink
            .records
            .iter()
            .any(|r| r.display_path.contains("junction-to-dir-000\\")),
        "junction contents must not be enumerated under Never"
    );
    // The junction target itself is counted exactly once (via dir-000).
    assert_eq!(outcome.files_seen, sb.manifest.files);

    // Opt-in: following the junction whose target lies inside the root is
    // refused (double counting) and reported, not silently skipped.
    let opts = ScanOptions {
        reparse_policy: omnispace_lib::domain::ReparsePolicy::MountPointsOnly,
        ..options(2)
    };
    let (result, sink) = scan(&sb, &opts);
    let outcome = result.unwrap();
    assert_eq!(outcome.files_seen, sb.manifest.files);
    assert_eq!(outcome.errors, 1);
    assert!(
        sink.errors[0].message.contains("inside the scan root"),
        "{:?}",
        sink.errors
    );
    let _ = fs::remove_dir(&junction);
}

#[test]
fn unc_fixture_when_available() {
    let sb = sandbox(3, 4);
    let unc = match std::env::var("OMNISPACE_TEST_UNC_ROOT") {
        Ok(v) if !v.trim().is_empty() => v,
        _ => {
            let root = sb.display_root();
            let drive = root.chars().next().unwrap();
            format!("\\\\localhost\\{drive}$\\{}", &root[3..])
        }
    };
    let target = ScanTarget {
        internal_path: omnispace_lib::scan::api::internal_path_for(&unc),
        display_path: unc.clone(),
        target_kind: TargetKind::UncPath,
        scan_profile: ScanProfile::Standard,
    };
    let mut sink = CollectingSink::default();
    match scanner().scan(&target, &options(4), &mut sink, &CancellationToken::new()) {
        Ok(outcome) => {
            assert!(!sink.records.is_empty());
            assert!(sink
                .records
                .iter()
                .all(|r| r.display_path.starts_with(&unc)));
            if std::env::var("OMNISPACE_TEST_UNC_ROOT").is_err() {
                // Admin-share mirror of our own sandbox: totals must match.
                assert_eq!(outcome.files_seen, sb.manifest.files);
                assert_eq!(outcome.logical_bytes, sb.manifest.bytes);
            }
        }
        Err(ScanFailure::RootInaccessible(err)) => {
            eprintln!("SKIP: UNC root {unc} not accessible here: {err}");
        }
        Err(other) => panic!("unexpected failure: {other:?}"),
    }
}

#[test]
fn independent_concurrent_scans_through_the_manager() {
    let a = sandbox(10, 40);
    let b = sandbox(6, 15);
    let tmp = tempfile::tempdir().unwrap();
    let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
    dirs.ensure().unwrap();
    let catalog = Arc::new(Mutex::new(CatalogDb::open(dirs.catalog_db()).unwrap()));
    let manager = Arc::new(ScanManager::new(
        ScanResourceConfig {
            max_concurrent_scans: 4,
            global_worker_budget: 8,
            max_workers_per_scan: 4,
            batch_size: 200,
            queue_capacity_batches: 4,
            progress_interval_ms: 50,
        },
        dirs.clone(),
        Arc::clone(&catalog),
        Arc::new(NoopEvents),
    ));
    let scanner: Arc<dyn Scanner> = Arc::new(scanner());
    let start = |sb: &Sandbox, name: &str| {
        manager
            .start_scan(StartScan {
                target: sb.target(),
                options: options(4),
                display_name: name.into(),
                scanner: Arc::clone(&scanner),
            })
            .unwrap()
            .scan_id
    };
    let id_a = start(&a, "A");
    let id_b = start(&b, "B");
    assert_eq!(manager.wait(&id_a, WAIT), Some(ScanState::Completed));
    assert_eq!(manager.wait(&id_b, WAIT), Some(ScanState::Completed));

    let query = SqliteQueryService::new(dirs.clone());
    let sa = query.scope_summary(&id_a, None).unwrap();
    let sb_ = query.scope_summary(&id_b, None).unwrap();
    assert_eq!(sa.file_count, a.manifest.files);
    assert_eq!(sa.folder_count, a.manifest.dirs + 1);
    assert_eq!(sa.logical_bytes, a.manifest.bytes);
    assert_eq!(sb_.file_count, b.manifest.files);
    assert_eq!(sb_.folder_count, b.manifest.dirs + 1);
    assert_eq!(sb_.logical_bytes, b.manifest.bytes);
}

#[test]
fn cancellation_stops_a_running_scan() {
    let sb = sandbox(40, 200);
    let token = CancellationToken::new();
    let scanner = Arc::new(scanner());
    let target = sb.target();
    let opts = options(2);
    let handle = {
        let (scanner, token) = (Arc::clone(&scanner), token.clone());
        std::thread::spawn(move || {
            let mut sink = CollectingSink::default();
            let r = scanner.scan(&target, &opts, &mut sink, &token);
            (r, sink.records.len())
        })
    };
    std::thread::sleep(Duration::from_millis(30));
    token.cancel();
    let (result, records) = handle.join().unwrap();
    // Either the scan was cancelled mid-flight or it was simply fast enough to
    // finish first; both are correct, but a cancelled run must be partial.
    match result {
        Err(ScanFailure::Cancelled) => {
            assert!(records < (sb.manifest.files + sb.manifest.dirs + 1) as usize)
        }
        Ok(outcome) => assert_eq!(outcome.files_seen, sb.manifest.files),
        Err(other) => panic!("{other:?}"),
    }
}
