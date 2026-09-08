//! Stage-by-stage acceptance for the duplicate engine (PRD AT-07).
//!
//! These run against a real temporary directory tree, because the point of the
//! engine is reading actual file contents. The scan databases are built through
//! the production `ScanWriter` from that tree, so the paths the engine opens
//! are the paths the scan recorded.
//!
//! Windows-specific path handling (`\\?\`, UNC) is not exercised here; see
//! `internal_path_for` unit tests and the Windows CI note in the phase report.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use omnispace_lib::db::{CatalogScan, NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    DuplicateFailureKind, DuplicateRunState, FileRecord, NodeId, ObjectType, ScanId, ScanProfile,
    ScanSource, ScanState, TargetKind,
};
use omnispace_lib::duplicates::{DuplicateRunConfig, DuplicateScope};
use omnispace_lib::query::PageRequest;
use omnispace_lib::AppState;

const PAGE: PageRequest = PageRequest {
    offset: 0,
    limit: 100,
};

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    let mut file = fs::File::create(&path).expect("create fixture file");
    file.write_all(bytes).expect("write fixture file");
    file.sync_all().expect("sync fixture file");
    path
}

fn modified_ms(path: &Path) -> i64 {
    let meta = fs::metadata(path).expect("metadata");
    let modified = meta.modified().expect("mtime");
    i64::try_from(
        modified
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("post-epoch mtime")
            .as_millis(),
    )
    .expect("mtime fits i64")
}

/// Write already-built records into a fresh scan database rooted at `root`,
/// finalize it, and catalog it as finished.
fn index_records(state: &AppState, scan_id: &str, root: &Path, records: Vec<FileRecord>) -> ScanId {
    let scan_id = ScanId::new(scan_id);
    let root_path = root.to_string_lossy().into_owned();
    let db = ScanDb::create(
        state.dirs.scan_db(&scan_id).expect("scan db path"),
        &NewScan {
            scan_id: scan_id.clone(),
            root_display_path: root_path.clone(),
            // POSIX fixtures need no long-path rewriting; on Windows these
            // differ and `internal_path_for` maps between them.
            root_internal_path: root_path.clone(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Standard,
            started_at: 1,
            filesystem_type: None,
            volume_identity: Some(format!("vol-{scan_id}")),
        },
    )
    .expect("create scan db");

    let mut writer = ScanWriter::new(db).expect("writer");
    writer.write_records(&records).expect("write records");
    let db = writer
        .finalize(ScanState::Completed, 2)
        .expect("finalize scan");
    let meta = db.metadata().expect("scan metadata");

    state
        .catalog
        .lock()
        .expect("catalog lock")
        .upsert_scan(&CatalogScan {
            scan_id: scan_id.clone(),
            display_name: scan_id.to_string(),
            display_path: meta.root_display_path.clone(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Standard,
            source: ScanSource::Local,
            state: ScanState::Completed,
            started_at: 1,
            completed_at: Some(2),
            file_count: meta.file_count,
            folder_count: meta.folder_count,
            logical_bytes: meta.logical_bytes,
            allocated_bytes: Some(meta.allocated_bytes),
            error_count: 0,
            db_file: format!("scans/{scan_id}.db"),
            phase: None,
            heartbeat_at: None,
            paused_ms: 0,
            failure: None,
            stale_at: None,
        })
        .expect("catalog row");
    scan_id
}

/// Index a real directory into a scan database and catalog it as finished.
fn index_tree(state: &AppState, scan_id: &str, root: &Path) -> ScanId {
    let root_path = root.to_string_lossy().into_owned();
    let mut records = vec![FileRecord {
        node_id: NodeId(1),
        parent_id: None,
        depth: 0,
        name: root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        display_path: root_path,
        object_type: ObjectType::Directory,
        logical_size: 0,
        allocated_size: None,
        created_at: None,
        modified_at: None,
        attributes: None,
        reparse_tag: None,
        owner_sid: Some("S-1-5-21-fixture".into()),
        file_identity: None,
        hard_link_count: None,
    }];
    let mut next_id = 2i64;
    let mut entries: Vec<_> = fs::read_dir(root)
        .expect("read fixture dir")
        .filter_map(Result::ok)
        .collect();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let meta = entry.metadata().expect("entry metadata");
        if !meta.is_file() {
            continue;
        }
        let path = entry.path();
        records.push(FileRecord {
            node_id: NodeId(next_id),
            parent_id: Some(NodeId(1)),
            depth: 1,
            name: entry.file_name().to_string_lossy().into_owned(),
            display_path: path.to_string_lossy().into_owned(),
            object_type: ObjectType::File,
            logical_size: meta.len(),
            allocated_size: Some(meta.len()),
            created_at: None,
            modified_at: Some(modified_ms(&path)),
            attributes: None,
            reparse_tag: None,
            owner_sid: Some("S-1-5-21-fixture".into()),
            file_identity: None,
            hard_link_count: None,
        });
        next_id += 1;
    }

    index_records(state, scan_id, root, records)
}

fn scope(scan_id: &ScanId) -> DuplicateScope {
    DuplicateScope {
        scan_id: scan_id.clone(),
        node_id: None,
    }
}

fn wait_for_terminal(
    state: &AppState,
    run_id: &omnispace_lib::domain::DuplicateRunId,
) -> DuplicateRunState {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let summary = state.duplicates.summary(run_id).expect("run summary");
        if summary.run.state.is_terminal() {
            return summary.run.state;
        }
        assert!(Instant::now() < deadline, "duplicate run did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Build the AT-07 tree: exact duplicates, a same-size pair that differs, a
/// file that changes after the scan, an unreadable candidate, and one copy in
/// a second root.
struct Fixture {
    /// Declared first so the exclusive handle is released before the temp
    /// directory tries to delete the file it points at.
    _lock: Option<fs::File>,
    _tmp: tempfile::TempDir,
    state: AppState,
    scan_a: ScanId,
    scan_b: ScanId,
    duplicate_payload: Vec<u8>,
    locked: PathBuf,
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = AppState::new(tmp.path().join("OmniSpace")).expect("app state");

    let root_a = tmp.path().join("root-a");
    let root_b = tmp.path().join("root-b");
    fs::create_dir_all(&root_a).expect("root a");
    fs::create_dir_all(&root_b).expect("root b");

    let payload: Vec<u8> = (0..8192u32).map(|i| (i % 251) as u8).collect();
    write_file(&root_a, "dup-1.bin", &payload);
    write_file(&root_a, "dup-2.bin", &payload);

    // Same size, one byte apart: must never be called a duplicate.
    let mut left = vec![b'a'; 4096];
    let mut right = left.clone();
    left[4095] = b'L';
    right[4095] = b'R';
    write_file(&root_a, "same-size-a.bin", &left);
    write_file(&root_a, "same-size-b.bin", &right);

    // Changed after the scan indexed it (size preserved, contents and mtime not).
    let changing = write_file(&root_a, "changing.bin", &vec![b'c'; 2048]);
    write_file(&root_a, "changing-partner.bin", &vec![b'c'; 2048]);

    // Unreadable candidate.
    let locked = write_file(&root_a, "locked-a.bin", &vec![b'k'; 1024]);
    write_file(&root_a, "locked-b.bin", &vec![b'k'; 1024]);

    // The cross-root copy.
    write_file(&root_b, "copy-of-dup.bin", &payload);

    let scan_a = index_tree(&state, "scan-a", &root_a);
    let scan_b = index_tree(&state, "scan-b", &root_b);

    // Now break the two candidates, after indexing.
    std::thread::sleep(Duration::from_millis(1100)); // distinct mtime second
    fs::write(&changing, vec![b'x'; 2048]).expect("rewrite changing file");
    // Making a file unreadable is platform-specific. `chmod 000` denies
    // permission on Unix; on Windows it only sets the read-only attribute and
    // the file stays readable, so hold a deny-all handle instead and let the
    // engine meet a sharing violation.
    #[cfg(unix)]
    let lock = {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
        None
    };
    #[cfg(windows)]
    let lock = {
        use std::os::windows::fs::OpenOptionsExt;
        Some(
            fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&locked)
                .expect("exclusive handle"),
        )
    };

    Fixture {
        _lock: lock,
        _tmp: tmp,
        state,
        scan_a,
        scan_b,
        duplicate_payload: payload,
        locked,
    }
}

#[test]
fn only_true_matches_reach_confirmed_groups() {
    let fx = fixture();
    let config = DuplicateRunConfig {
        scopes: vec![scope(&fx.scan_a), scope(&fx.scan_b)],
        ..DuplicateRunConfig::default()
    };
    let started = fx
        .state
        .duplicates
        .start(config)
        .expect("start duplicate run");
    let run_id = started.run.run_id.clone();
    let state = wait_for_terminal(&fx.state, &run_id);
    assert_eq!(
        state,
        DuplicateRunState::CompletedWithErrors,
        "the unreadable and changed candidates are errors, not silence"
    );

    let groups =
        omnispace_lib::commands::duplicates::groups(&fx.state, &run_id, PAGE).expect("groups page");
    assert_eq!(groups.items.len(), 1, "exactly one confirmed group");
    let group = &groups.items[0];
    assert_eq!(group.size, fx.duplicate_payload.len() as u64);
    assert_eq!(group.member_count, 3, "two in root A, one in root B");
    assert_eq!(group.total_bytes, 3 * 8192);
    assert_eq!(
        group.redundant_bytes,
        2 * 8192,
        "keeping one copy is what could be recovered"
    );
    assert!(!group.verified, "byte verification was not requested");

    let members =
        omnispace_lib::commands::duplicates::group_files(&fx.state, &run_id, group.group_id, PAGE)
            .expect("group files");
    assert_eq!(members.items.len(), 3);
    let mut scans: Vec<_> = members
        .items
        .iter()
        .map(|m| m.scan_id.to_string())
        .collect();
    scans.sort();
    scans.dedup();
    assert_eq!(scans, vec!["scan-a", "scan-b"], "the group spans two roots");
    for member in &members.items {
        assert!(member.owner_sid.is_some());
        assert!(member.modified_at.is_some());
        assert_eq!(member.size, 8192);
    }

    // Nothing else was ever grouped.
    let names: Vec<String> = members
        .items
        .iter()
        .map(|m| m.display_path.rsplit('/').next().unwrap_or("").to_string())
        .collect();
    for forbidden in [
        "same-size-a.bin",
        "same-size-b.bin",
        "changing.bin",
        "changing-partner.bin",
        "locked-a.bin",
        "locked-b.bin",
    ] {
        assert!(!names.contains(&forbidden.to_string()), "{forbidden}");
    }

    let failures = omnispace_lib::commands::duplicates::failures(&fx.state, &run_id, PAGE)
        .expect("failures page");
    let changed: Vec<_> = failures
        .items
        .iter()
        .filter(|f| f.kind == DuplicateFailureKind::Changed)
        .collect();
    assert_eq!(changed.len(), 1, "the rewritten file is reported");
    assert!(changed[0].display_path.ends_with("changing.bin"));

    // `chmod` is a no-op for root, so only assert when the fixture really did
    // make the file unreadable. The kind depends on how the platform refuses:
    // `EACCES` is a permission failure, a Windows sharing violation is not.
    if fs::File::open(&fx.locked).is_err() {
        let denied: Vec<_> = failures
            .items
            .iter()
            .filter(|f| f.display_path.ends_with("locked-a.bin"))
            .collect();
        assert_eq!(denied.len(), 1, "the unreadable candidate is reported");
        assert!(
            matches!(
                denied[0].kind,
                DuplicateFailureKind::Inaccessible | DuplicateFailureKind::ReadError
            ),
            "unexpected failure kind {:?}",
            denied[0].kind
        );
        assert!(denied[0].os_code.is_some(), "the OS code is preserved");
    }

    let summary = fx.state.duplicates.summary(&run_id).expect("summary");
    assert_eq!(summary.run.progress.group_count, 1);
    assert_eq!(summary.run.progress.duplicate_files, 3);
    assert_eq!(summary.run.progress.redundant_bytes, 2 * 8192);
    assert!(summary.run.progress.bytes_read >= 3 * 8192);
    assert!(summary.run.progress.failure_count >= 1);
    assert!(summary.run.completed_at.is_some());
    assert_eq!(summary.phase, None, "no live phase once finished");
}

#[test]
fn byte_verification_reaches_the_same_groups_and_marks_them_verified() {
    let fx = fixture();
    let config = DuplicateRunConfig {
        scopes: vec![scope(&fx.scan_a), scope(&fx.scan_b)],
        verify_bytes: true,
        ..DuplicateRunConfig::default()
    };
    let started = fx.state.duplicates.start(config).expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_terminal(&fx.state, &run_id);

    let groups =
        omnispace_lib::commands::duplicates::groups(&fx.state, &run_id, PAGE).expect("groups page");
    assert_eq!(groups.items.len(), 1);
    assert_eq!(groups.items[0].member_count, 3);
    assert!(groups.items[0].verified, "stage D ran");

    let summary = fx.state.duplicates.summary(&run_id).expect("summary");
    assert!(
        summary.run.progress.bytes_read > 3 * 8192,
        "verification re-reads the members"
    );
}

#[test]
fn a_run_scoped_to_one_scan_never_reaches_across_roots() {
    let fx = fixture();
    let config = DuplicateRunConfig {
        scopes: vec![scope(&fx.scan_b)],
        ..DuplicateRunConfig::default()
    };
    let started = fx.state.duplicates.start(config).expect("start run");
    let run_id = started.run.run_id.clone();
    assert_eq!(
        wait_for_terminal(&fx.state, &run_id),
        DuplicateRunState::Completed
    );
    let groups =
        omnispace_lib::commands::duplicates::groups(&fx.state, &run_id, PAGE).expect("groups page");
    assert!(
        groups.items.is_empty(),
        "root B holds one copy; a duplicate needs two"
    );
}

#[test]
fn minimum_size_keeps_small_files_out_of_the_candidate_set() {
    let fx = fixture();
    let config = DuplicateRunConfig {
        scopes: vec![scope(&fx.scan_a), scope(&fx.scan_b)],
        min_size_bytes: 16_384,
        ..DuplicateRunConfig::default()
    };
    let started = fx.state.duplicates.start(config).expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_terminal(&fx.state, &run_id);
    let summary = fx.state.duplicates.summary(&run_id).expect("summary");
    assert_eq!(summary.run.progress.candidate_files, 0);
    assert_eq!(summary.run.progress.bytes_read, 0, "nothing was opened");
}

#[test]
fn runs_are_serialised_and_deletable() {
    let fx = fixture();
    let config = DuplicateRunConfig {
        scopes: vec![scope(&fx.scan_a)],
        ..DuplicateRunConfig::default()
    };
    let started = fx
        .state
        .duplicates
        .start(config.clone())
        .expect("start run");
    let run_id = started.run.run_id.clone();
    wait_for_terminal(&fx.state, &run_id);

    let listed = fx.state.duplicates.list().expect("list runs");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].run.scope_count, 1);
    assert!(listed[0].run.scope_summary.contains("root-a"));

    let db_path = fx
        .state
        .dirs
        .duplicate_run_db(&run_id)
        .expect("run db path");
    assert!(db_path.is_file());
    fx.state.duplicates.delete(&run_id).expect("delete run");
    assert!(!db_path.exists(), "the results database goes with the row");
    assert_eq!(
        fx.state.duplicates.delete(&run_id).unwrap_err().code,
        "DUPLICATE_RUN_NOT_FOUND"
    );
}

#[test]
fn unknown_scans_and_ids_are_refused_before_any_file_is_opened() {
    let fx = fixture();
    let missing = DuplicateRunConfig {
        scopes: vec![DuplicateScope {
            scan_id: ScanId::new("nope"),
            node_id: None,
        }],
        ..DuplicateRunConfig::default()
    };
    assert_eq!(
        fx.state.duplicates.start(missing).unwrap_err().code,
        "SCAN_NOT_FOUND"
    );
    let traversal = DuplicateRunConfig {
        scopes: vec![DuplicateScope {
            scan_id: ScanId::new("../etc"),
            node_id: None,
        }],
        ..DuplicateRunConfig::default()
    };
    assert_eq!(
        fx.state.duplicates.start(traversal).unwrap_err().code,
        "INVALID_SCAN_ID"
    );
    assert_eq!(
        fx.state
            .duplicates
            .summary(&omnispace_lib::domain::DuplicateRunId::new("../x"))
            .unwrap_err()
            .code,
        "INVALID_DUPLICATE_RUN_ID"
    );
    assert!(fx.state.duplicates.list().expect("list").is_empty());
    let _ = Arc::clone(&fx.state.duplicates);
}

fn dir_record(node_id: i64, parent_id: Option<i64>, depth: u32, path: &Path) -> FileRecord {
    FileRecord {
        node_id: NodeId(node_id),
        parent_id: parent_id.map(NodeId),
        depth,
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        display_path: path.to_string_lossy().into_owned(),
        object_type: ObjectType::Directory,
        logical_size: 0,
        allocated_size: None,
        created_at: None,
        modified_at: None,
        attributes: None,
        reparse_tag: None,
        owner_sid: Some("S-1-5-21-fixture".into()),
        file_identity: None,
        hard_link_count: None,
    }
}

/// Issue #90: a folder cannot be analysed together with the whole scan or an
/// ancestor folder that already contains it, and none of that overlap
/// checking may register a catalog row or a session for the refused run.
#[test]
fn overlapping_scopes_on_one_scan_are_refused_before_a_run_is_registered() {
    let fx = fixture();

    // Whole scan vs. a folder on it, either order: refused, nothing
    // registered.
    let whole_and_folder = DuplicateRunConfig {
        scopes: vec![
            scope(&fx.scan_a),
            DuplicateScope {
                scan_id: fx.scan_a.clone(),
                node_id: Some(NodeId(1)),
            },
        ],
        ..DuplicateRunConfig::default()
    };
    assert_eq!(
        fx.state
            .duplicates
            .start(whole_and_folder)
            .unwrap_err()
            .code,
        "OVERLAPPING_DUPLICATE_SCOPES"
    );
    assert!(fx.state.duplicates.list().expect("list").is_empty());

    // A nested tree: root(1) -> a(2) -> a/b(3); root(1) -> c(4). No files
    // needed -- the overlap check runs before any candidate is read.
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("root-nested");
    fs::create_dir_all(&root).expect("root");
    let dir_a = root.join("a");
    let dir_b = dir_a.join("b");
    let dir_c = root.join("c");
    fs::create_dir_all(&dir_b).expect("a/b");
    fs::create_dir_all(&dir_c).expect("c");
    let records = vec![
        dir_record(1, None, 0, &root),
        dir_record(2, Some(1), 1, &dir_a),
        dir_record(3, Some(2), 2, &dir_b),
        dir_record(4, Some(1), 1, &dir_c),
    ];
    let scan_nested = index_records(&fx.state, "scan-nested", &root, records);

    let folder_then_child = DuplicateRunConfig {
        scopes: vec![
            DuplicateScope {
                scan_id: scan_nested.clone(),
                node_id: Some(NodeId(2)),
            },
            DuplicateScope {
                scan_id: scan_nested.clone(),
                node_id: Some(NodeId(3)),
            },
        ],
        ..DuplicateRunConfig::default()
    };
    assert_eq!(
        fx.state
            .duplicates
            .start(folder_then_child)
            .unwrap_err()
            .code,
        "OVERLAPPING_DUPLICATE_SCOPES"
    );
    assert!(fx.state.duplicates.list().expect("list").is_empty());

    let child_then_folder = DuplicateRunConfig {
        scopes: vec![
            DuplicateScope {
                scan_id: scan_nested.clone(),
                node_id: Some(NodeId(3)),
            },
            DuplicateScope {
                scan_id: scan_nested.clone(),
                node_id: Some(NodeId(2)),
            },
        ],
        ..DuplicateRunConfig::default()
    };
    assert_eq!(
        fx.state
            .duplicates
            .start(child_then_folder)
            .unwrap_err()
            .code,
        "OVERLAPPING_DUPLICATE_SCOPES"
    );
    assert!(fx.state.duplicates.list().expect("list").is_empty());

    // Siblings never overlap and the run proceeds normally.
    let siblings = DuplicateRunConfig {
        scopes: vec![
            DuplicateScope {
                scan_id: scan_nested.clone(),
                node_id: Some(NodeId(2)),
            },
            DuplicateScope {
                scan_id: scan_nested.clone(),
                node_id: Some(NodeId(4)),
            },
        ],
        ..DuplicateRunConfig::default()
    };
    let started = fx.state.duplicates.start(siblings).expect("start run");
    let run_id = started.run.run_id.clone();
    let state = wait_for_terminal(&fx.state, &run_id);
    assert_eq!(state, DuplicateRunState::Completed);
    let groups =
        omnispace_lib::commands::duplicates::groups(&fx.state, &run_id, PAGE).expect("groups page");
    assert!(groups.items.is_empty());
}

#[test]
fn cancelling_keeps_whatever_was_already_confirmed() {
    let fx = fixture();
    let config = DuplicateRunConfig {
        scopes: vec![scope(&fx.scan_a), scope(&fx.scan_b)],
        ..DuplicateRunConfig::default()
    };
    let started = fx.state.duplicates.start(config).expect("start run");
    let run_id = started.run.run_id.clone();
    fx.state.duplicates.cancel(&run_id).expect("cancel");
    let state = wait_for_terminal(&fx.state, &run_id);
    assert!(
        matches!(
            state,
            DuplicateRunState::Cancelled | DuplicateRunState::CompletedWithErrors
        ),
        "a run that finished before the cancel landed is still a valid outcome, got {state:?}"
    );
    // Either way the results database is readable, never half-written.
    let groups = omnispace_lib::commands::duplicates::groups(&fx.state, &run_id, PAGE)
        .expect("groups page after cancel");
    assert!(groups.items.len() <= 1);
}
