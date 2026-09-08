#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Phase 10 acceptance: manual file operations.
//!
//! Every test builds its own temp sandbox and indexes it into a real scan
//! database through the production writer, so the operations under test see
//! exactly the metadata a real scan would have recorded. Nothing here touches
//! a path outside its `TempDir`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use omnispace_lib::app_state::AppState;
use omnispace_lib::db::{CatalogScan, NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    CollisionPolicy, DuplicateRunId, FileRecord, ItemIssue, ItemOutcome, NodeId, ObjectType,
    OperationId, OperationKind, OperationState, ScanId, ScanProfile, ScanSource, ScanState,
    TargetKind,
};
use omnispace_lib::duplicates::{DuplicateRunConfig, DuplicateScope};
use omnispace_lib::operations::{OperationItemRef, OperationPlan, PlanGroup};
use omnispace_lib::query::PageRequest;

const PAGE: PageRequest = PageRequest {
    offset: 0,
    limit: 500,
};

// ---------------------------------------------------------------------------
// Sandbox + indexing helpers
// ---------------------------------------------------------------------------

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(&path, bytes).expect("write fixture");
    path
}

fn modified_ms(path: &Path) -> i64 {
    let meta = fs::metadata(path).expect("metadata");
    let time = meta.modified().expect("modified");
    time.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Walk a real directory into a real scan database. Depth-first, parents
/// before children, exactly as the production writer expects.
fn index_tree(state: &AppState, name: &str, root: &Path) -> ScanId {
    index_tree_with_source(state, name, root, ScanSource::Local)
}

/// Same as [`index_tree`], but records the scan under the given `ScanSource`
/// -- used to build an imported-scan fixture (issue #15).
fn index_tree_with_source(state: &AppState, name: &str, root: &Path, source: ScanSource) -> ScanId {
    let scan_id = ScanId::new(name);
    let display_root = root.to_string_lossy().into_owned();
    let db = ScanDb::create(
        state.dirs.scan_db(&scan_id).unwrap(),
        &NewScan {
            scan_id: scan_id.clone(),
            root_display_path: display_root.clone(),
            root_internal_path: display_root.clone(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Standard,
            started_at: 1,
            filesystem_type: None,
            volume_identity: None,
        },
    )
    .expect("scan db");

    let mut records = vec![FileRecord {
        node_id: NodeId(1),
        parent_id: None,
        depth: 0,
        name: root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| display_root.clone()),
        display_path: display_root.clone(),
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
    let mut queue = vec![(root.to_path_buf(), NodeId(1), 1u32)];
    while let Some((dir, parent_id, depth)) = queue.pop() {
        let mut entries: Vec<_> = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let meta = entry.metadata().expect("entry metadata");
            let path = entry.path();
            let node_id = NodeId(next_id);
            next_id += 1;
            let is_dir = meta.is_dir();
            records.push(FileRecord {
                node_id,
                parent_id: Some(parent_id),
                depth,
                name: entry.file_name().to_string_lossy().into_owned(),
                display_path: path.to_string_lossy().into_owned(),
                object_type: if is_dir {
                    ObjectType::Directory
                } else {
                    ObjectType::File
                },
                logical_size: if is_dir { 0 } else { meta.len() },
                allocated_size: None,
                created_at: None,
                modified_at: (!is_dir).then(|| modified_ms(&path)),
                attributes: None,
                reparse_tag: None,
                owner_sid: Some("S-1-5-21-fixture".into()),
                file_identity: None,
                hard_link_count: None,
            });
            if is_dir {
                queue.push((path, node_id, depth + 1));
            }
        }
    }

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
            display_name: name.into(),
            display_path: meta.root_display_path.clone(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Standard,
            source,
            state: ScanState::Completed,
            started_at: 1,
            completed_at: Some(2),
            file_count: meta.file_count,
            folder_count: meta.folder_count,
            logical_bytes: meta.logical_bytes,
            allocated_bytes: None,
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

struct Fixture {
    _tmp: tempfile::TempDir,
    state: AppState,
    root: PathBuf,
    out: PathBuf,
    scan_id: ScanId,
}

/// A small tree: three files at the root and one nested folder.
fn fixture() -> Fixture {
    fixture_with_source(ScanSource::Local)
}

/// Same as [`fixture`], but records the scan under the given `ScanSource` --
/// used to exercise an imported scan (issue #15).
fn fixture_with_source(source: ScanSource) -> Fixture {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = AppState::new(tmp.path().join("OmniSpace")).expect("app state");
    let root = tmp.path().join("data");
    let out = tmp.path().join("out");
    fs::create_dir_all(&root).expect("root");
    fs::create_dir_all(&out).expect("out");
    write_file(&root, "alpha.txt", b"alpha");
    write_file(&root, "beta.txt", b"beta!!");
    write_file(&root, "gamma.txt", b"gamma-contents");
    write_file(&root, "nested/inner.txt", b"inner");
    let scan_id = index_tree_with_source(&state, "scan-a", &root, source);
    Fixture {
        _tmp: tmp,
        state,
        root,
        out,
        scan_id,
    }
}

impl Fixture {
    /// Node id of a path inside the indexed tree. The relative path is joined
    /// component by component: `Path::join` keeps an embedded `/` verbatim on
    /// Windows, which would never match the backslash form the scan recorded.
    fn node(&self, relative: &str) -> NodeId {
        let mut path = self.root.clone();
        for part in relative.split('/') {
            path.push(part);
        }
        let target = path.to_string_lossy().into_owned();
        let db = ScanDb::open_read_only(self.state.dirs.scan_db(&self.scan_id).unwrap())
            .expect("open scan db");
        let id: i64 = db
            .connection()
            .query_row(
                "SELECT id FROM nodes WHERE display_path = ?1",
                [&target],
                |row| row.get(0),
            )
            .unwrap_or_else(|e| panic!("no node for {target}: {e}"));
        NodeId(id)
    }

    fn refs(&self, relatives: &[&str]) -> Vec<OperationItemRef> {
        relatives
            .iter()
            .map(|r| OperationItemRef {
                scan_id: self.scan_id.clone(),
                node_id: self.node(r),
            })
            .collect()
    }

    fn plan(&self, kind: OperationKind, relatives: &[&str]) -> OperationPlan {
        OperationPlan {
            kind,
            items: self.refs(relatives),
            collision_policy: CollisionPolicy::Skip,
            initiated_by: "test".into(),
            groups: Vec::new(),
        }
    }

    /// Preview, execute, and wait for the batch to finish.
    fn run(&self, plan: OperationPlan) -> OperationId {
        let preview = self.state.operations.preview(plan).expect("preview");
        let id = preview.operation_id.clone();
        self.state.operations.execute(&id).expect("execute");
        self.wait(&id);
        id
    }

    fn wait(&self, id: &OperationId) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let record = self.state.operations.get(id).expect("record");
            if record.state.is_terminal() {
                return;
            }
            assert!(Instant::now() < deadline, "operation did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn items(&self, id: &OperationId) -> Vec<omnispace_lib::db::CatalogOperationItem> {
        self.state.operations.items(id, PAGE).expect("items").items
    }

    fn item(&self, id: &OperationId, name: &str) -> omnispace_lib::db::CatalogOperationItem {
        self.items(id)
            .into_iter()
            .find(|i| i.source_path.ends_with(name))
            .unwrap_or_else(|| panic!("no journal row for {name}"))
    }

    fn is_stale(&self) -> bool {
        self.state
            .catalog
            .lock()
            .expect("catalog lock")
            .get_scan(&self.scan_id)
            .expect("scan row")
            .expect("scan exists")
            .stale_at
            .is_some()
    }
}

// ---------------------------------------------------------------------------
// Acceptance
// ---------------------------------------------------------------------------

#[test]
fn a_file_replaced_after_the_scan_is_not_deleted_under_its_old_identity() {
    let fx = fixture();
    // AT-10 TOCTOU: the object at this path is no longer the one that was
    // indexed. It must survive, and the journal must say why.
    let plan = fx.plan(OperationKind::PermanentDelete, &["alpha.txt", "beta.txt"]);
    let preview = fx.state.operations.preview(plan).expect("preview");

    std::thread::sleep(Duration::from_millis(1100)); // a distinct mtime second
    fs::write(fx.root.join("alpha.txt"), b"REPLACED").expect("replace");

    let id = preview.operation_id.clone();
    fx.state.operations.execute(&id).expect("execute");
    fx.wait(&id);

    assert!(
        fx.root.join("alpha.txt").exists(),
        "the replaced file must not be deleted"
    );
    assert_eq!(
        fs::read(fx.root.join("alpha.txt")).unwrap(),
        b"REPLACED",
        "and must not be touched"
    );
    assert!(
        !fx.root.join("beta.txt").exists(),
        "the untouched file went"
    );

    let alpha = fx.item(&id, "alpha.txt");
    assert_eq!(alpha.outcome, ItemOutcome::Skipped);
    assert_eq!(alpha.issue, Some(ItemIssue::Changed));
    assert!(alpha.message.is_some(), "the reason is recorded");

    let record = fx.state.operations.get(&id).expect("record");
    assert_eq!(record.state, OperationState::CompletedWithErrors);
    assert_eq!(record.progress.succeeded, 1);
    assert_eq!(record.progress.skipped, 1);
    assert!(fx.is_stale(), "a delete invalidates the scan");
}

#[test]
fn a_file_swapped_for_a_folder_is_refused_as_a_replacement() {
    let fx = fixture();
    let plan = fx.plan(OperationKind::PermanentDelete, &["gamma.txt"]);
    let preview = fx.state.operations.preview(plan).expect("preview");

    fs::remove_file(fx.root.join("gamma.txt")).expect("remove");
    fs::create_dir(fx.root.join("gamma.txt")).expect("mkdir");

    let id = preview.operation_id.clone();
    fx.state.operations.execute(&id).expect("execute");
    fx.wait(&id);

    assert!(fx.root.join("gamma.txt").is_dir(), "the folder survives");
    let row = fx.item(&id, "gamma.txt");
    assert_eq!(row.outcome, ItemOutcome::Skipped);
    assert_eq!(row.issue, Some(ItemIssue::Replaced));
}

#[test]
fn a_partial_batch_finishes_the_rest_and_records_every_item() {
    let fx = fixture();
    let plan = fx.plan(
        OperationKind::Copy {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        &["alpha.txt", "beta.txt", "gamma.txt"],
    );
    let preview = fx.state.operations.preview(plan).expect("preview");

    // One source disappears between preview and execution.
    fs::remove_file(fx.root.join("beta.txt")).expect("remove");

    let id = preview.operation_id.clone();
    fx.state.operations.execute(&id).expect("execute");
    fx.wait(&id);

    assert!(fx.out.join("alpha.txt").exists());
    assert!(fx.out.join("gamma.txt").exists());
    assert!(!fx.out.join("beta.txt").exists());

    let record = fx.state.operations.get(&id).expect("record");
    assert_eq!(record.progress.total_items, 3);
    assert_eq!(record.progress.processed_items, 3);
    assert_eq!(record.progress.succeeded, 2);
    assert_eq!(record.progress.skipped, 1);
    assert_eq!(record.state, OperationState::CompletedWithErrors);

    let rows = fx.items(&id);
    assert_eq!(rows.len(), 3, "every selected item has a journal row");
    assert!(rows.iter().all(|r| r.outcome != ItemOutcome::Pending));
    let beta = fx.item(&id, "beta.txt");
    assert_eq!(beta.issue, Some(ItemIssue::Missing));

    // A copy leaves the sources alone.
    assert!(fx.root.join("alpha.txt").exists());
}

#[test]
fn an_imported_scan_can_be_planned_against_and_absent_paths_come_back_missing() {
    let fx = fixture_with_source(ScanSource::Imported);
    let plan = fx.plan(
        OperationKind::Copy {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        &["alpha.txt", "beta.txt"],
    );
    // The origin machine's paths are not re-rooted on import
    // (import_export/import.rs keeps manifest.root_display_path), so on
    // another machine an item simply is not there. Issue #15: that is
    // FR-904 revalidation's answer, not a separate permission class.
    fs::remove_file(fx.root.join("beta.txt")).expect("remove");
    let preview = fx
        .state
        .operations
        .preview(plan)
        .expect("an imported scan can be previewed");
    assert_eq!(preview.missing, 1);
    assert!(preview
        .warnings
        .iter()
        .any(|w| w.contains("no longer where the scan found them")));
    let beta = preview
        .items
        .iter()
        .find(|i| i.display_path.ends_with("beta.txt"))
        .expect("beta row");
    assert_eq!(beta.issue, Some(ItemIssue::Missing));
    let alpha = preview
        .items
        .iter()
        .find(|i| i.display_path.ends_with("alpha.txt"))
        .expect("alpha row");
    assert_eq!(alpha.issue, None);
}

#[test]
fn collisions_are_left_alone_by_default_and_suffixed_on_request() {
    let fx = fixture();
    write_file(&fx.out, "alpha.txt", b"already here");

    let mut plan = fx.plan(
        OperationKind::Copy {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        &["alpha.txt"],
    );
    let preview = fx.state.operations.preview(plan.clone()).expect("preview");
    assert_eq!(
        preview.collisions, 1,
        "the preview says so before anything runs"
    );
    assert_eq!(preview.items[0].issue, Some(ItemIssue::Collision));

    let id = preview.operation_id.clone();
    fx.state.operations.execute(&id).expect("execute");
    fx.wait(&id);
    assert_eq!(
        fs::read(fx.out.join("alpha.txt")).unwrap(),
        b"already here",
        "skip means the existing file is untouched"
    );
    assert_eq!(fx.item(&id, "alpha.txt").issue, Some(ItemIssue::Collision));

    plan.collision_policy = CollisionPolicy::KeepBoth;
    let id = fx.run(plan);
    assert_eq!(
        fs::read(fx.out.join("alpha.txt")).unwrap(),
        b"already here",
        "keep both still does not overwrite"
    );
    assert_eq!(fs::read(fx.out.join("alpha (2).txt")).unwrap(), b"alpha");
    assert_eq!(fx.item(&id, "alpha.txt").outcome, ItemOutcome::Succeeded);
}

#[test]
fn move_and_rename_land_where_the_preview_said_and_mark_the_scan_stale() {
    let fx = fixture();
    let id = fx.run(fx.plan(
        OperationKind::Move {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        &["alpha.txt"],
    ));
    assert!(!fx.root.join("alpha.txt").exists());
    assert_eq!(fs::read(fx.out.join("alpha.txt")).unwrap(), b"alpha");
    let row = fx.item(&id, "alpha.txt");
    assert_eq!(row.outcome, ItemOutcome::Succeeded);
    assert!(row
        .destination_path
        .as_deref()
        .is_some_and(|d| d.ends_with("alpha.txt")));
    assert!(fx.is_stale());

    let id = fx.run(fx.plan(
        OperationKind::Rename {
            new_name: "renamed.txt".into(),
        },
        &["beta.txt"],
    ));
    assert!(!fx.root.join("beta.txt").exists());
    assert_eq!(fs::read(fx.root.join("renamed.txt")).unwrap(), b"beta!!");
    assert_eq!(fx.item(&id, "beta.txt").outcome, ItemOutcome::Succeeded);
}

#[test]
fn archiving_writes_a_zip_and_never_removes_an_original() {
    let fx = fixture();
    let zip_path = fx.out.join("bundle.zip");
    let id = fx.run(fx.plan(
        OperationKind::ArchiveZip {
            destination: zip_path.to_string_lossy().into_owned(),
        },
        &["alpha.txt", "nested"],
    ));

    let record = fx.state.operations.get(&id).expect("record");
    assert_eq!(record.progress.succeeded, 2);
    assert!(zip_path.is_file(), "the archive exists");

    let mut archive = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
    let mut names: Vec<String> = (0..archive.len())
        .map(|i| archive.by_index(i).unwrap().name().to_string())
        .collect();
    names.sort();
    assert_eq!(names, vec!["alpha.txt", "nested/inner.txt"]);

    assert!(fx.root.join("alpha.txt").exists(), "originals stay");
    assert!(fx.root.join("nested/inner.txt").exists());
    assert!(
        !fx.is_stale(),
        "an archive to another folder changes nothing"
    );
}

#[cfg(unix)]
#[test]
fn a_failed_archive_item_has_no_member_in_the_zip() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    let zip_path = fx.out.join("bundle.zip");
    let preview = fx
        .state
        .operations
        .preview(fx.plan(
            OperationKind::ArchiveZip {
                destination: zip_path.to_string_lossy().into_owned(),
            },
            &["alpha.txt", "beta.txt", "gamma.txt"],
        ))
        .expect("preview");
    // Metadata still matches the scan, so revalidation passes; only the
    // open fails.
    let beta = fx.root.join("beta.txt");
    fs::set_permissions(&beta, fs::Permissions::from_mode(0o000)).expect("chmod");
    let id = preview.operation_id.clone();
    fx.state.operations.execute(&id).expect("execute");
    fx.wait(&id);
    fs::set_permissions(&beta, fs::Permissions::from_mode(0o644)).expect("chmod back");

    let record = fx.state.operations.get(&id).expect("record");
    assert_eq!(record.state, OperationState::CompletedWithErrors);
    assert_eq!(record.progress.succeeded, 2);
    assert_eq!(record.progress.failed, 1);

    let row = fx.item(&id, "beta.txt");
    assert_eq!(row.outcome, ItemOutcome::Failed);
    assert_eq!(row.issue, Some(ItemIssue::Inaccessible));

    let mut archive = zip::ZipArchive::new(fs::File::open(&zip_path).unwrap()).unwrap();
    let mut names: Vec<String> = (0..archive.len())
        .map(|i| archive.by_index(i).unwrap().name().to_string())
        .collect();
    names.sort();
    assert_eq!(
        names,
        vec!["alpha.txt", "gamma.txt"],
        "a Failed item has no member"
    );
}

#[test]
fn quarantine_preserves_the_relative_path_and_journals_the_original() {
    let fx = fixture();
    let quarantine = fx.out.join("quarantine");
    let id = fx.run(fx.plan(
        OperationKind::Quarantine {
            quarantine_root: quarantine.to_string_lossy().into_owned(),
        },
        &["nested/inner.txt"],
    ));

    assert!(!fx.root.join("nested/inner.txt").exists(), "it moved");
    let landed = walk_files(&quarantine);
    assert_eq!(landed.len(), 1, "{landed:?}");
    let moved = &landed[0];
    assert!(
        moved.to_string_lossy().ends_with("nested/inner.txt")
            || moved.to_string_lossy().ends_with("nested\\inner.txt"),
        "the relative path survives: {moved:?}"
    );
    assert_eq!(fs::read(moved).unwrap(), b"inner");

    let row = fx.item(&id, "inner.txt");
    assert_eq!(row.outcome, ItemOutcome::Succeeded);
    assert!(
        row.source_path.contains("nested"),
        "the original path is journaled: {}",
        row.source_path
    );
    assert!(row.destination_path.is_some(), "and so is the destination");
}

/// Issue #96: `quarantine::is_inside` existed but had no caller, so nothing
/// stopped a Quarantine plan whose root already contained the source item.
/// Preview computed `<root>/<today>/<relative>`, which is neither equal to
/// the source nor already present, so the item sailed through as an
/// ordinary move -- nesting it one level deeper under a date folder every
/// time it was re-quarantined, and detaching the journaled relative path
/// from where the item actually started out.
#[test]
fn quarantining_something_already_in_quarantine_is_refused_at_preview() {
    let fx = fixture();
    let root = fx.root.join("nested");

    let plan = fx.plan(
        OperationKind::Quarantine {
            quarantine_root: root.to_string_lossy().into_owned(),
        },
        &["nested/inner.txt"],
    );
    let preview = fx.state.operations.preview(plan).expect("preview");
    assert_eq!(preview.unsupported, 1);
    assert_eq!(preview.items[0].issue, Some(ItemIssue::Unsupported));
    assert!(
        preview
            .warnings
            .iter()
            .any(|w| w == "1 item(s) cannot take part in this operation"),
        "{:?}",
        preview.warnings
    );

    let id = preview.operation_id.clone();
    fx.state.operations.execute(&id).expect("execute");
    fx.wait(&id);

    assert!(
        fx.root.join("nested/inner.txt").exists(),
        "a refused quarantine touches nothing"
    );
    assert_eq!(
        walk_files(&root).len(),
        1,
        "nothing lands nested under a date folder"
    );
    let row = fx.item(&id, "inner.txt");
    assert_eq!(row.outcome, ItemOutcome::Failed);
    assert_eq!(row.issue, Some(ItemIssue::Unsupported));
    assert_eq!(
        fx.state.operations.get(&id).unwrap().state,
        OperationState::CompletedWithErrors
    );
}

#[test]
fn recycling_is_refused_rather_than_becoming_a_delete() {
    let fx = fixture();
    let capabilities = fx.state.operations.capabilities(None);
    let id = fx.run(fx.plan(OperationKind::Recycle, &["alpha.txt"]));
    let row = fx.item(&id, "alpha.txt");

    if capabilities.recycle_bin {
        // Windows: the Shell handled it, and the file left the tree.
        assert_eq!(row.outcome, ItemOutcome::Succeeded, "{:?}", row.message);
        assert!(!fx.root.join("alpha.txt").exists());
    } else {
        // Everywhere else: refused, and — the point of the test — the file is
        // still there. A missing recycle bin never becomes a delete.
        assert_eq!(row.outcome, ItemOutcome::Failed);
        assert_eq!(row.issue, Some(ItemIssue::Unsupported));
        assert!(
            fx.root.join("alpha.txt").exists(),
            "a refused recycle deletes nothing"
        );
        assert_eq!(
            fx.state.operations.get(&id).unwrap().state,
            OperationState::CompletedWithErrors
        );
    }
}

#[test]
fn nothing_runs_that_was_not_previewed() {
    let fx = fixture();
    let unknown = OperationId::new("op-does-not-exist");
    let err = fx.state.operations.execute(&unknown).unwrap_err();
    assert_eq!(err.code, "OPERATION_NOT_PREVIEWED");

    // A preview may only be executed once.
    let id = fx.run(fx.plan(OperationKind::PermanentDelete, &["gamma.txt"]));
    let err = fx.state.operations.execute(&id).unwrap_err();
    assert_eq!(err.code, "OPERATION_NOT_PREVIEWED");
}

#[test]
fn a_plan_that_could_not_terminate_is_refused_before_it_starts() {
    let fx = fixture();
    // Copying a folder into itself.
    let inside = fx.root.join("nested").join("deeper");
    let err = fx
        .state
        .operations
        .preview(fx.plan(
            OperationKind::Copy {
                destination: inside.to_string_lossy().into_owned(),
            },
            &["nested"],
        ))
        .unwrap_err();
    assert_eq!(err.code, "DESTINATION_INSIDE_SOURCE");
}

#[test]
fn the_journal_survives_the_operation_and_can_be_removed_afterwards() {
    let fx = fixture();
    let id = fx.run(fx.plan(
        OperationKind::Copy {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        &["alpha.txt"],
    ));

    let listed = fx.state.operations.list(50).expect("journal");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].operation_id, id);
    assert_eq!(listed[0].initiated_by, "test");
    assert_eq!(listed[0].scan_ids, vec![fx.scan_id.clone()]);

    fx.state.operations.delete(&id).expect("remove entry");
    assert!(fx.state.operations.list(50).expect("journal").is_empty());
    assert!(fx
        .state
        .operations
        .items(&id, PAGE)
        .unwrap()
        .items
        .is_empty());
}

/// `get` reporting a terminal state is the only signal a caller has that the
/// batch is over, so a delete issued the instant it appears must succeed.
/// Run enough batches that the worker's own tail (terminal row written, then
/// the session retired) gets interleaved with the observer at least once.
#[test]
fn an_operation_seen_as_finished_can_be_removed_at_once() {
    let fx = fixture();
    for _ in 0..40 {
        let id = fx.run(fx.plan(
            OperationKind::Copy {
                destination: fx.out.to_string_lossy().into_owned(),
            },
            &["alpha.txt"],
        ));
        fx.state
            .operations
            .delete(&id)
            .expect("a finished operation must be removable");
    }
    assert!(fx.state.operations.list(50).expect("journal").is_empty());
}

#[test]
fn cancelling_stops_the_batch_and_records_what_it_never_reached() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let state = AppState::new(tmp.path().join("OmniSpace")).expect("app state");
    let root = tmp.path().join("many");
    let out = tmp.path().join("out");
    fs::create_dir_all(&root).expect("root");
    fs::create_dir_all(&out).expect("out");
    // Enough work that the loop is still running when the cancel arrives.
    let payload = vec![b'x'; 32 * 1024];
    for i in 0..1_500 {
        write_file(&root, &format!("f{i:04}.bin"), &payload);
    }
    let scan_id = index_tree(&state, "scan-many", &root);
    let items: Vec<OperationItemRef> = {
        let db = ScanDb::open_read_only(state.dirs.scan_db(&scan_id).unwrap()).expect("scan db");
        let mut stmt = db
            .connection()
            .prepare("SELECT id FROM nodes WHERE object_type = 0 ORDER BY id")
            .expect("prepare");
        let rows = stmt.query_map([], |r| r.get::<_, i64>(0)).expect("query");
        rows.map(|id| OperationItemRef {
            scan_id: scan_id.clone(),
            node_id: NodeId(id.expect("row")),
        })
        .collect()
    };
    assert_eq!(items.len(), 1_500);

    let preview = state
        .operations
        .preview(OperationPlan {
            kind: OperationKind::Copy {
                destination: out.to_string_lossy().into_owned(),
            },
            items,
            collision_policy: CollisionPolicy::Skip,
            initiated_by: "test".into(),
            groups: Vec::new(),
        })
        .expect("preview");
    let id = preview.operation_id.clone();
    state.operations.execute(&id).expect("execute");

    // Wait until the batch is genuinely under way, then stop it.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let record = state.operations.get(&id).expect("record");
        if record.progress.processed_items > 0 {
            break;
        }
        assert!(
            !record.state.is_terminal(),
            "the batch finished before it could be cancelled"
        );
        assert!(Instant::now() < deadline, "the batch never started");
        std::thread::sleep(Duration::from_millis(1));
    }
    state.operations.cancel(&id).expect("cancel");

    let deadline = Instant::now() + Duration::from_secs(60);
    let record = loop {
        let record = state.operations.get(&id).expect("record");
        if record.state.is_terminal() {
            break record;
        }
        assert!(Instant::now() < deadline, "cancel was not honoured");
        std::thread::sleep(Duration::from_millis(10));
    };

    assert_eq!(record.state, OperationState::Cancelled);
    assert!(
        record.progress.processed_items < record.progress.total_items,
        "a cancel that processed everything proves nothing"
    );

    let mut rows = Vec::new();
    let mut offset = 0u64;
    loop {
        let page = state
            .operations
            .items(&id, PageRequest { offset, limit: 500 })
            .expect("items");
        assert_eq!(
            page.total,
            Some(1_500),
            "every item still has a journal row"
        );
        if page.items.is_empty() {
            break;
        }
        offset += page.items.len() as u64;
        rows.extend(page.items);
    }
    assert_eq!(rows.len(), 1_500);
    assert!(
        rows.iter().all(|r| r.outcome != ItemOutcome::Pending),
        "nothing is left pending: what was not reached is recorded as cancelled"
    );
    assert!(rows.iter().any(|r| r.issue == Some(ItemIssue::Cancelled)));
}

fn walk_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                out.push(path);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Hostile scan databases
// ---------------------------------------------------------------------------

/// Overwrite one node's `name` column, simulating a scan database this build
/// did not produce -- which is exactly what an imported `.omniscan` package is.
fn tamper_name(fx: &Fixture, relative: &str, name: &str) {
    let mut path = fx.root.clone();
    for part in relative.split('/') {
        path.push(part);
    }
    let display = path.to_string_lossy().into_owned();
    let db = ScanDb::open(fx.state.dirs.scan_db(&fx.scan_id).unwrap()).expect("open scan db");
    let changed = db
        .connection()
        .execute(
            "UPDATE nodes SET name = ?1 WHERE display_path = ?2",
            [name, display.as_str()],
        )
        .expect("tamper");
    assert_eq!(changed, 1, "tampered exactly one row");
}

#[test]
fn a_crafted_node_name_cannot_copy_outside_the_chosen_destination() {
    let fx = fixture();
    let outside = fx.out.parent().expect("tmp root").join("escaped.txt");
    tamper_name(&fx, "alpha.txt", "../escaped.txt");

    let plan = fx.plan(
        OperationKind::Copy {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        &["alpha.txt"],
    );
    if let Ok(preview) = fx.state.operations.preview(plan) {
        let id = preview.operation_id.clone();
        if fx.state.operations.execute(&id).is_ok() {
            fx.wait(&id);
        }
    }

    assert!(
        !outside.exists(),
        "a name from the scan database escaped the destination folder: {}",
        outside.display()
    );
}

#[test]
fn a_crafted_absolute_node_name_cannot_replace_the_chosen_destination() {
    let fx = fixture();
    let outside = fx.out.parent().expect("tmp root").join("absolute.txt");
    tamper_name(&fx, "beta.txt", &outside.to_string_lossy());

    let plan = fx.plan(
        OperationKind::Copy {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        &["beta.txt"],
    );
    if let Ok(preview) = fx.state.operations.preview(plan) {
        let id = preview.operation_id.clone();
        if fx.state.operations.execute(&id).is_ok() {
            fx.wait(&id);
        }
    }

    assert!(
        !outside.exists(),
        "an absolute name from the scan database replaced the destination entirely: {}",
        outside.display()
    );
}

// ---------------------------------------------------------------------------
// Admission control
// ---------------------------------------------------------------------------

/// A mutator that parks in `delete` until it is released, so a batch can be
/// held in the `Running` state for as long as a test needs it there.
struct GatedMutator {
    gate: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
}

impl GatedMutator {
    fn new() -> Self {
        Self {
            gate: std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
        }
    }

    fn release(&self) {
        let (lock, cv) = &*self.gate;
        *lock.lock().expect("gate") = true;
        cv.notify_all();
    }
}

impl omnispace_lib::operations::FileMutator for GatedMutator {
    fn copy(
        &self,
        _src: &Path,
        _dst: &Path,
        _cancel: &omnispace_lib::domain::CancellationToken,
    ) -> Result<u64, omnispace_lib::operations::validate::Rejection> {
        unreachable!("this test only deletes")
    }

    fn move_to(
        &self,
        _src: &Path,
        _dst: &Path,
        _cancel: &omnispace_lib::domain::CancellationToken,
    ) -> Result<u64, omnispace_lib::operations::validate::Rejection> {
        unreachable!("this test only deletes")
    }

    fn rename(
        &self,
        _src: &Path,
        _dst: &Path,
    ) -> Result<(), omnispace_lib::operations::validate::Rejection> {
        unreachable!("this test only deletes")
    }

    fn recycle(&self, _src: &Path) -> Result<(), omnispace_lib::operations::validate::Rejection> {
        unreachable!("this test only deletes")
    }

    fn delete(
        &self,
        _src: &Path,
        _cancel: &omnispace_lib::domain::CancellationToken,
    ) -> Result<(), omnispace_lib::operations::validate::Rejection> {
        let (lock, cv) = &*self.gate;
        let mut released = lock.lock().expect("gate");
        while !*released {
            released = cv.wait(released).expect("gate wait");
        }
        Ok(())
    }

    fn supports_recycle(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "gated"
    }
}

#[test]
fn two_simultaneous_confirmations_start_exactly_one_batch() {
    use std::sync::{Arc, Barrier};

    let fx = fixture();
    let mutator = Arc::new(GatedMutator::new());
    let manager = Arc::new(omnispace_lib::operations::OperationManager::with_mutator(
        fx.state.dirs.clone(),
        Arc::clone(&fx.state.catalog),
        Arc::clone(&fx.state.duplicates),
        Arc::new(omnispace_lib::operations::NoopOperationEvents),
        Arc::clone(&mutator) as Arc<dyn omnispace_lib::operations::FileMutator>,
    ));

    let first = manager
        .preview(fx.plan(OperationKind::PermanentDelete, &["alpha.txt"]))
        .expect("first preview")
        .operation_id;
    let second = manager
        .preview(fx.plan(OperationKind::PermanentDelete, &["beta.txt"]))
        .expect("second preview")
        .operation_id;

    let barrier = Arc::new(Barrier::new(2));
    let handles: Vec<_> = [first, second]
        .into_iter()
        .map(|id| {
            let manager = Arc::clone(&manager);
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                manager.execute(&id).is_ok()
            })
        })
        .collect();
    let admitted = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .filter(|ok| *ok)
        .count();

    mutator.release();

    assert_eq!(
        admitted, 1,
        "MAX_ACTIVE_OPERATIONS is 1, so exactly one of two simultaneous confirmations \
         may start a destructive batch"
    );

    // Let the admitted batch finish before the fixture's temp tree is dropped.
    let deadline = Instant::now() + Duration::from_secs(30);
    while manager
        .list(10)
        .expect("journal")
        .iter()
        .any(|r| !r.state.is_terminal())
    {
        assert!(Instant::now() < deadline, "batch did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------
// Overwrite ordering (issue #92)
// ---------------------------------------------------------------------------

/// Delegates every mutation to [`omnispace_lib::operations::StdMutator`], but
/// changes the source the instant it is asked to clear the way for an
/// Overwrite -- exactly what a concurrent editor racing the confirmed batch
/// would do. Proves the destination's removal never runs before the source's
/// final revalidation.
struct OverwriteRacer {
    source: PathBuf,
}

impl omnispace_lib::operations::FileMutator for OverwriteRacer {
    fn copy(
        &self,
        src: &Path,
        dst: &Path,
        cancel: &omnispace_lib::domain::CancellationToken,
    ) -> Result<u64, omnispace_lib::operations::validate::Rejection> {
        omnispace_lib::operations::StdMutator.copy(src, dst, cancel)
    }

    fn move_to(
        &self,
        src: &Path,
        dst: &Path,
        cancel: &omnispace_lib::domain::CancellationToken,
    ) -> Result<u64, omnispace_lib::operations::validate::Rejection> {
        omnispace_lib::operations::StdMutator.move_to(src, dst, cancel)
    }

    fn rename(
        &self,
        src: &Path,
        dst: &Path,
    ) -> Result<(), omnispace_lib::operations::validate::Rejection> {
        omnispace_lib::operations::StdMutator.rename(src, dst)
    }

    fn recycle(&self, src: &Path) -> Result<(), omnispace_lib::operations::validate::Rejection> {
        omnispace_lib::operations::StdMutator.recycle(src)
    }

    fn delete(
        &self,
        src: &Path,
        cancel: &omnispace_lib::domain::CancellationToken,
    ) -> Result<(), omnispace_lib::operations::validate::Rejection> {
        omnispace_lib::operations::StdMutator.delete(src, cancel)
    }

    fn remove_for_overwrite(
        &self,
        dst: &Path,
    ) -> Result<(), omnispace_lib::operations::validate::Rejection> {
        fs::write(
            &self.source,
            b"changed while the destination was being removed",
        )
        .expect("race the source");
        omnispace_lib::operations::fsops::remove_object(dst)
    }

    fn supports_recycle(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "overwrite-racer"
    }
}

/// Before the fix, `run_one` resolved the collision (removing the existing
/// destination under `CollisionPolicy::Overwrite`) *before* the source's
/// final revalidation. A source that changed in that gap then failed
/// `still_matches` after the destination was already gone, leaving nothing
/// written in its place. The fix revalidates first, so a source that changes
/// during the removal itself is a scenario that can no longer arise from the
/// ordering -- this test instead proves the removal only ever runs after that
/// last check has already passed, by having the removal be the thing that
/// changes the source, and confirming the item still succeeds and the
/// destination is not left empty-handed.
#[test]
fn an_overwrite_never_removes_the_destination_after_the_last_source_check() {
    use std::sync::Arc;

    let fx = fixture();
    let source = fx.root.join("alpha.txt");
    let existing = write_file(&fx.out, "alpha.txt", b"the existing destination");

    let manager = Arc::new(omnispace_lib::operations::OperationManager::with_mutator(
        fx.state.dirs.clone(),
        Arc::clone(&fx.state.catalog),
        Arc::clone(&fx.state.duplicates),
        Arc::new(omnispace_lib::operations::NoopOperationEvents),
        Arc::new(OverwriteRacer { source }) as Arc<dyn omnispace_lib::operations::FileMutator>,
    ));

    let mut plan = fx.plan(
        OperationKind::Copy {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        &["alpha.txt"],
    );
    plan.collision_policy = CollisionPolicy::Overwrite;

    let preview = manager.preview(plan).expect("preview");
    assert_eq!(preview.collisions, 1);
    let id = preview.operation_id.clone();
    manager.execute(&id).expect("execute");

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let record = manager.get(&id).expect("record");
        if record.state.is_terminal() {
            break;
        }
        assert!(Instant::now() < deadline, "operation did not finish");
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(
        existing.exists(),
        "the destination must never be left removed with nothing written in its place"
    );
    let items = manager.items(&id, PAGE).expect("items").items;
    let row = items
        .iter()
        .find(|i| i.source_path.ends_with("alpha.txt"))
        .expect("journal row for alpha.txt");
    assert_eq!(row.outcome, ItemOutcome::Succeeded);
}

// ---------------------------------------------------------------------------
// Preview retention
// ---------------------------------------------------------------------------

/// Half an hour, matching `PREPARED_TTL_MS`. Not imported: the constant is
/// private, and a test that reaches for it would pass no matter what value it
/// held. This asserts the documented behaviour instead.
const TTL_MS: i64 = 30 * 60 * 1_000;

#[test]
fn a_preview_the_user_never_confirmed_does_not_outlive_its_ttl() {
    let fx = fixture();
    let plan = || fx.plan(OperationKind::PermanentDelete, &["alpha.txt"]);

    let abandoned = fx
        .state
        .operations
        .preview_at(plan(), 0)
        .expect("first preview")
        .operation_id;

    // Still confirmable well inside the window -- a dialog left open while the
    // user reads the warnings must not expire underneath them.
    assert!(
        fx.state.operations.preview_at(plan(), TTL_MS - 1).is_ok(),
        "a second preview inside the window is unremarkable"
    );
    assert!(
        fx.state.operations.get(&abandoned).is_err(),
        "not yet executed, so it has no journal row"
    );

    // One preview past the window sweeps it.
    fx.state
        .operations
        .preview_at(plan(), TTL_MS + 1)
        .expect("third preview");

    let refused = fx
        .state
        .operations
        .execute_at(&abandoned, TTL_MS + 1)
        .expect_err("an expired preview is not executable");
    assert_eq!(refused.code, "OPERATION_NOT_PREVIEWED");
}

#[test]
fn confirming_inside_the_window_still_runs_the_batch() {
    let fx = fixture();
    let preview = fx
        .state
        .operations
        .preview_at(fx.plan(OperationKind::PermanentDelete, &["gamma.txt"]), 0)
        .expect("preview");
    let id = preview.operation_id.clone();
    fx.state
        .operations
        .execute_at(&id, TTL_MS - 1)
        .expect("a confirmation inside the window runs");
    fx.wait(&id);
    assert!(!fx.root.join("gamma.txt").exists());
}

/// The TTL bounds how long an abandoned preview survives; dismissing the
/// dialog is meant to end it immediately. This is the difference between the
/// two: nothing here advances the clock, so the only thing that can make the
/// preview unexecutable is `discard` having actually dropped it.
#[test]
fn dismissing_the_confirmation_drops_the_preview_at_once() {
    let fx = fixture();
    let id = fx
        .state
        .operations
        .preview_at(fx.plan(OperationKind::PermanentDelete, &["alpha.txt"]), 0)
        .expect("preview")
        .operation_id;

    fx.state.operations.discard(&id);

    let refused = fx
        .state
        .operations
        .execute_at(&id, 1)
        .expect_err("a dismissed preview is not executable");
    assert_eq!(refused.code, "OPERATION_NOT_PREVIEWED");
    assert!(
        fx.root.join("alpha.txt").exists(),
        "and nothing was touched on the way"
    );
}

/// `discard` is called from a dialog close handler, which also fires on paths
/// where the preview has already gone -- confirmed, expired, or pushed off the
/// back of the queue. Those must not be errors, and must not disturb the
/// previews the user is still holding.
#[test]
fn discarding_a_preview_that_is_already_gone_is_harmless() {
    let fx = fixture();
    let keep = fx
        .state
        .operations
        .preview_at(fx.plan(OperationKind::PermanentDelete, &["alpha.txt"]), 0)
        .expect("preview")
        .operation_id;
    let gone = fx
        .state
        .operations
        .preview_at(fx.plan(OperationKind::PermanentDelete, &["gamma.txt"]), 0)
        .expect("preview")
        .operation_id;

    fx.state.operations.discard(&gone);
    fx.state.operations.discard(&gone);
    fx.state
        .operations
        .discard(&OperationId::new("op-never-existed"));

    fx.state
        .operations
        .execute_at(&keep, 1)
        .expect("the other preview is untouched");
    fx.wait(&keep);
    assert!(!fx.root.join("alpha.txt").exists());
}

// ---------------------------------------------------------------------------
// Terminal-state / session-retirement ordering (Phase 18 audit, finding F-1)
// ---------------------------------------------------------------------------

/// Subscriber that acts on the terminal event the way the UI does: the moment
/// it is told a batch finished, it tries to remove that batch from the journal.
///
/// This is the whole point of the test. `OperationManager::run` used to emit
/// the terminal `State` event *before* retiring the in-memory session, and
/// `delete`/`cancel` key off exactly that session map — so a subscriber acting
/// on the event it had just received could be told `OPERATION_RUNNING` about an
/// operation the same event described as `Completed`. Polling `get()` in a loop
/// (which is what the older test did) only reproduces it when the scheduler
/// cooperates; reaching in from inside `emit` closes the window deterministically
/// and fails 100% of the time when the ordering regresses.
struct DeleteOnTerminal {
    manager: std::sync::OnceLock<std::sync::Weak<omnispace_lib::operations::OperationManager>>,
    outcome: std::sync::Mutex<Option<Result<(), String>>>,
}

impl DeleteOnTerminal {
    fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            manager: std::sync::OnceLock::new(),
            outcome: std::sync::Mutex::new(None),
        })
    }

    fn outcome(&self) -> Option<Result<(), String>> {
        self.outcome.lock().expect("outcome lock").clone()
    }
}

impl omnispace_lib::operations::OperationEventSink for DeleteOnTerminal {
    fn emit(&self, event: omnispace_lib::operations::OperationEvent) {
        if !matches!(
            event.kind,
            omnispace_lib::operations::OperationEventKind::State
        ) || !event.operation.state.is_terminal()
        {
            return;
        }
        let Some(manager) = self.manager.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let result = manager
            .delete(&event.operation.operation_id)
            .map_err(|e| e.code);
        *self.outcome.lock().expect("outcome lock") = Some(result);
    }
}

#[test]
fn a_finished_operation_is_deletable_the_instant_its_terminal_event_is_delivered() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let events = DeleteOnTerminal::new();
    let state = AppState::with_events(
        tmp.path().join("OmniSpace"),
        std::sync::Arc::new(omnispace_lib::scan::NoopEvents),
        std::sync::Arc::new(omnispace_lib::duplicates::NoopDuplicateEvents),
        std::sync::Arc::clone(&events)
            as std::sync::Arc<dyn omnispace_lib::operations::OperationEventSink>,
        std::sync::Arc::new(omnispace_lib::import_export::NoopImportExportEvents),
        std::sync::Arc::new(omnispace_lib::ai::NoopAiEvents),
        std::sync::Arc::new(omnispace_lib::elevation::NoopElevationEvents),
    )
    .expect("app state");
    assert!(
        events
            .manager
            .set(std::sync::Arc::downgrade(&state.operations))
            .is_ok(),
        "the sink is wired to the manager exactly once"
    );

    let root = tmp.path().join("data");
    let out = tmp.path().join("out");
    fs::create_dir_all(&root).expect("root");
    fs::create_dir_all(&out).expect("out");
    write_file(&root, "alpha.txt", b"alpha");
    let scan_id = index_tree(&state, "scan-terminal", &root);

    let node = {
        let db = ScanDb::open_read_only(state.dirs.scan_db(&scan_id).unwrap()).expect("scan db");
        let target = root.join("alpha.txt").to_string_lossy().into_owned();
        let id: i64 = db
            .connection()
            .query_row(
                "SELECT id FROM nodes WHERE display_path = ?1",
                [&target],
                |row| row.get(0),
            )
            .expect("node row");
        NodeId(id)
    };

    let preview = state
        .operations
        .preview(OperationPlan {
            kind: OperationKind::Copy {
                destination: out.to_string_lossy().into_owned(),
            },
            items: vec![OperationItemRef {
                scan_id: scan_id.clone(),
                node_id: node,
            }],
            collision_policy: CollisionPolicy::Skip,
            initiated_by: "test".into(),
            groups: Vec::new(),
        })
        .expect("preview");
    let id = preview.operation_id.clone();
    state.operations.execute(&id).expect("execute");

    let deadline = Instant::now() + Duration::from_secs(30);
    let outcome = loop {
        if let Some(outcome) = events.outcome() {
            break outcome;
        }
        assert!(Instant::now() < deadline, "no terminal event was delivered");
        std::thread::sleep(Duration::from_millis(10));
    };

    assert_eq!(
        outcome,
        Ok(()),
        "a subscriber acting on the terminal event must not be told the batch is still running"
    );
}

fn wait_for_duplicate_run_terminal(state: &AppState, run_id: &DuplicateRunId) {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let summary = state.duplicates.summary(run_id).expect("run summary");
        if summary.run.state.is_terminal() {
            return;
        }
        assert!(Instant::now() < deadline, "duplicate run did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The preview's "every copy selected" warning must come from the run store,
/// not from a client-supplied count: this test proves it by running a real
/// duplicate-detection pass over its own tree, then previewing operations
/// against the group that pass actually found. It doubles as the lock-order
/// tripwire for `OperationManager::group_member_counts`: both managers share
/// one catalog `Arc<Mutex<_>>`, so a member-count read issued while a catalog
/// guard is still held would deadlock this test rather than merely fail it.
#[test]
fn preview_reads_group_membership_from_the_run_store() {
    let fx = fixture();
    let dup_root = fx._tmp.path().join("dups");
    fs::create_dir_all(&dup_root).expect("dup root");
    write_file(&dup_root, "dup-1.txt", &[7u8; 64]);
    write_file(&dup_root, "dup-2.txt", &[7u8; 64]);
    write_file(&dup_root, "dup-3.txt", &[7u8; 64]);
    write_file(&dup_root, "solo.txt", &[9u8; 64]);
    let scan_id = index_tree(&fx.state, "scan-dups", &dup_root);

    let started = fx
        .state
        .duplicates
        .start(DuplicateRunConfig {
            scopes: vec![DuplicateScope {
                scan_id: scan_id.clone(),
                node_id: None,
            }],
            ..DuplicateRunConfig::default()
        })
        .expect("start duplicate run");
    let run_id = started.run.run_id.clone();
    wait_for_duplicate_run_terminal(&fx.state, &run_id);

    let (group_id, members): (i64, Vec<OperationItemRef>) = {
        let db = fx.state.duplicates.open_results(&run_id).expect("results");
        let group = db
            .list_groups(PAGE)
            .expect("list groups")
            .items
            .into_iter()
            .next()
            .expect("one group");
        assert_eq!(group.member_count, 3);
        let members = db
            .list_group_files(group.group_id, PAGE)
            .expect("list group files")
            .items
            .into_iter()
            .map(|f| OperationItemRef {
                scan_id: f.scan_id,
                node_id: f.node_id,
            })
            .collect();
        (group.group_id, members)
    };

    // All three members selected: the warning fires, using the store's count.
    let mut plan = OperationPlan {
        kind: OperationKind::PermanentDelete,
        items: members.clone(),
        collision_policy: CollisionPolicy::Skip,
        initiated_by: "test".into(),
        groups: vec![PlanGroup {
            run_id: run_id.clone(),
            group_id,
            items: members.clone(),
        }],
    };
    let preview = fx.state.operations.preview(plan.clone()).expect("preview");
    assert!(
        preview.warnings.iter().any(|w| {
            w == "Every copy in 1 duplicate group is selected. Nothing of those files would stay where it is."
        }),
        "warnings were {:?}",
        preview.warnings
    );

    // Only two of the three members selected: a client can no longer claim a
    // count of two by lying about member_count, so no warning fires.
    let partial_members = members[..2].to_vec();
    plan.items.clone_from(&partial_members);
    plan.groups = vec![PlanGroup {
        run_id: run_id.clone(),
        group_id,
        items: partial_members,
    }];
    let preview = fx.state.operations.preview(plan.clone()).expect("preview");
    assert!(!preview.warnings.iter().any(|w| w.starts_with("Every copy")));

    // Copy never removes an original, so the warning must never appear there.
    let copy_plan = OperationPlan {
        kind: OperationKind::Copy {
            destination: fx.out.to_string_lossy().into_owned(),
        },
        items: members.clone(),
        collision_policy: CollisionPolicy::Skip,
        initiated_by: "test".into(),
        groups: vec![PlanGroup {
            run_id: run_id.clone(),
            group_id,
            items: members.clone(),
        }],
    };
    let preview = fx.state.operations.preview(copy_plan).expect("preview");
    assert!(!preview.warnings.iter().any(|w| w.starts_with("Every copy")));

    // No groups on the plan: never a warning, regardless of the selection.
    let no_groups = OperationPlan {
        kind: OperationKind::PermanentDelete,
        items: members.clone(),
        collision_policy: CollisionPolicy::Skip,
        initiated_by: "test".into(),
        groups: Vec::new(),
    };
    let preview = fx.state.operations.preview(no_groups).expect("preview");
    assert!(!preview.warnings.iter().any(|w| w.starts_with("Every copy")));

    // An unknown group id in a real run is refused, not silently ignored.
    let unknown_group = OperationPlan {
        kind: OperationKind::PermanentDelete,
        items: members.clone(),
        collision_policy: CollisionPolicy::Skip,
        initiated_by: "test".into(),
        groups: vec![PlanGroup {
            run_id: run_id.clone(),
            group_id: group_id + 1_000,
            items: members.clone(),
        }],
    };
    assert_eq!(
        fx.state.operations.preview(unknown_group).unwrap_err().code,
        "DUPLICATE_GROUP_NOT_FOUND"
    );

    // An unknown run id is refused the same way.
    let unknown_run = OperationPlan {
        kind: OperationKind::PermanentDelete,
        items: members.clone(),
        collision_policy: CollisionPolicy::Skip,
        initiated_by: "test".into(),
        groups: vec![PlanGroup {
            run_id: DuplicateRunId::new("dup-nope"),
            group_id,
            items: members.clone(),
        }],
    };
    assert_eq!(
        fx.state.operations.preview(unknown_run).unwrap_err().code,
        "DUPLICATE_RUN_NOT_FOUND"
    );

    // A malformed run id is refused at plan validation.
    let malformed_run = OperationPlan {
        kind: OperationKind::PermanentDelete,
        items: members.clone(),
        collision_policy: CollisionPolicy::Skip,
        initiated_by: "test".into(),
        groups: vec![PlanGroup {
            run_id: DuplicateRunId::new("../x"),
            group_id,
            items: members,
        }],
    };
    assert_eq!(
        fx.state.operations.preview(malformed_run).unwrap_err().code,
        "INVALID_DUPLICATE_RUN_ID"
    );
}
