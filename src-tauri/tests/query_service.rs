//! Database integration tests (TEST_STRATEGY.md §2 "Database integration"):
//! migrations, batch insert, rollups, filter/sort/paging — all verified against
//! expectations computed independently from the generated fixture records.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;

use omnispace_lib::db::{NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    FileRecord, NodeId, ObjectType, ScanControl, ScanId, ScanProfile, ScanState, TargetKind,
};
use omnispace_lib::fixtures::{generate, CollectingSink, FixtureManifest, FixtureSpec};
use omnispace_lib::query::{
    AgeBreakdownRequest, NodeFilter, NodeSortKey, OwnerBreakdownRequest, PageRequest, QueryService,
    ScanDbLocator, SearchRequest, SortDirection, SortSpec, SqliteQueryService,
};
use omnispace_lib::AppResult;

const DAY_MS: i64 = 86_400_000;

struct DirLocator(PathBuf);

impl ScanDbLocator for DirLocator {
    fn locate(&self, scan_id: &ScanId) -> AppResult<PathBuf> {
        Ok(self.0.join(format!("{}.db", scan_id.as_str())))
    }
}

fn new_scan(id: &str, root: &str) -> NewScan {
    NewScan {
        scan_id: ScanId::new(id),
        root_display_path: root.into(),
        root_internal_path: format!("\\\\?\\{root}"),
        target_kind: TargetKind::LocalFolder,
        profile: ScanProfile::Admin,
        started_at: 1_000,
        filesystem_type: Some("NTFS".into()),
        volume_identity: None,
    }
}

/// Write `spec` into `<dir>/<id>.db` and finalize. Returns manifest + records.
fn build_scan(dir: &Path, id: &str, spec: &FixtureSpec) -> (FixtureManifest, CollectingSink) {
    let db = ScanDb::create(
        dir.join(format!("{id}.db")),
        &new_scan(id, &spec.root_display_path),
    )
    .unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    let manifest = generate(spec, &mut writer, 97, &ScanControl::new()).unwrap();
    writer
        .finalize(ScanState::CompletedWithErrors, 2_000)
        .unwrap();

    let mut collected = CollectingSink::default();
    let again = generate(spec, &mut collected, 1_000, &ScanControl::new()).unwrap();
    assert_eq!(manifest, again);
    (manifest, collected)
}

fn is_file(r: &FileRecord) -> bool {
    r.object_type != ObjectType::Directory
}

/// Independent recursive rollup: subtree logical bytes / file count per directory.
fn rollup(records: &[FileRecord]) -> HashMap<i64, (u64, u64)> {
    let mut by_id: HashMap<i64, (u64, u64)> = HashMap::new();
    let parent: HashMap<i64, Option<i64>> = records
        .iter()
        .map(|r| (r.node_id.0, r.parent_id.map(|p| p.0)))
        .collect();
    for r in records.iter().filter(|r| is_file(r)) {
        let mut cur = r.parent_id.map(|p| p.0);
        while let Some(id) = cur {
            let e = by_id.entry(id).or_default();
            e.0 += r.logical_size;
            e.1 += 1;
            cur = parent[&id];
        }
    }
    by_id
}

fn descendants(records: &[FileRecord], root: i64) -> Vec<&FileRecord> {
    let mut children: HashMap<i64, Vec<&FileRecord>> = HashMap::new();
    for r in records {
        if let Some(p) = r.parent_id {
            children.entry(p.0).or_default().push(r);
        }
    }
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        for c in children.get(&id).into_iter().flatten() {
            out.push(*c);
            if c.object_type == ObjectType::Directory {
                stack.push(c.node_id.0);
            }
        }
    }
    out
}

#[test]
fn two_scan_databases_are_written_concurrently_and_stay_isolated() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let specs = [FixtureSpec::tiny(11), FixtureSpec::medium(22)];
    let handles: Vec<_> = specs
        .iter()
        .enumerate()
        .map(|(i, spec)| {
            let dir = dir.clone();
            let spec = spec.clone();
            thread::spawn(move || {
                let id = format!("scan-{i}");
                let db =
                    ScanDb::create(dir.join(format!("{id}.db")), &new_scan(&id, "E:\\")).unwrap();
                let mut writer = ScanWriter::new(db).unwrap();
                let manifest = generate(&spec, &mut writer, 500, &ScanControl::new()).unwrap();
                writer.finalize(ScanState::Completed, 5).unwrap();
                (id, manifest)
            })
        })
        .collect();
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    let service = SqliteQueryService::new(DirLocator(dir.clone()));
    for (id, manifest) in &results {
        let scan_id = ScanId::new(id.clone());
        let summary = service.scope_summary(&scan_id, None).unwrap();
        assert_eq!(summary.file_count, manifest.file_count, "{id}");
        assert_eq!(summary.folder_count, manifest.folder_count, "{id}");
        assert_eq!(summary.logical_bytes, manifest.logical_bytes, "{id}");
        assert_eq!(summary.error_count, manifest.error_count, "{id}");
        assert!(!summary.partial);
        let meta = ScanDb::open_read_only(dir.join(format!("{id}.db")))
            .unwrap()
            .metadata()
            .unwrap();
        assert_eq!(meta.file_count, manifest.file_count);
        assert!(meta.aggregates_ready);
    }
    assert_ne!(results[0].1.file_count, results[1].1.file_count);
    // Separate files on disk, nothing shared.
    assert!(dir.join("scan-0.db").is_file() && dir.join("scan-1.db").is_file());
}

#[test]
fn queries_match_independently_computed_expectations() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = FixtureSpec::tiny(3);
    let (manifest, sink) = build_scan(tmp.path(), "fx", &spec);
    let records = &sink.records;
    let scan = ScanId::new("fx");
    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));

    // ---- scope summary (root + subtree) ------------------------------------
    let root = service.scope_summary(&scan, None).unwrap();
    assert_eq!(root.file_count, manifest.file_count);
    assert_eq!(root.folder_count, manifest.folder_count);
    assert_eq!(root.logical_bytes, manifest.logical_bytes);
    assert_eq!(root.allocated_bytes_known, manifest.allocated_bytes_known);
    assert_eq!(
        root.allocated_unknown_count,
        manifest.allocated_unknown_count
    );
    assert_eq!(root.error_count, manifest.error_count);
    assert_eq!(
        root.newest_modified_at,
        records
            .iter()
            .filter(|r| is_file(r))
            .filter_map(|r| r.modified_at)
            .max()
    );

    let rolled = rollup(records);
    let (dir_id, &(dir_bytes, dir_files)) = rolled
        .iter()
        .filter(|(id, _)| **id != 1)
        .max_by_key(|(_, v)| v.1)
        .unwrap();
    let sub = service.scope_summary(&scan, Some(NodeId(*dir_id))).unwrap();
    assert_eq!(sub.logical_bytes, dir_bytes);
    assert_eq!(sub.file_count, dir_files);
    let desc = descendants(records, *dir_id);
    assert_eq!(
        sub.folder_count as usize,
        desc.iter()
            .filter(|r| r.object_type == ObjectType::Directory)
            .count()
    );

    // ---- children of root, sorted by rolled-up size, paged ---------------
    let root_children: Vec<&FileRecord> = records
        .iter()
        .filter(|r| r.parent_id == Some(NodeId(1)))
        .collect();
    let mut expected: Vec<(u64, String, i64)> = root_children
        .iter()
        .map(|r| {
            let size = if r.object_type == ObjectType::Directory {
                rolled.get(&r.node_id.0).map_or(0, |v| v.0)
            } else {
                r.logical_size
            };
            (size, r.name.to_lowercase(), r.node_id.0)
        })
        .collect();
    expected.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    let sort = SortSpec::default();
    let p1 = service
        .list_children(
            &scan,
            Some(NodeId(1)),
            sort,
            PageRequest {
                offset: 0,
                limit: 5,
            },
        )
        .unwrap();
    let p2 = service
        .list_children(
            &scan,
            Some(NodeId(1)),
            sort,
            PageRequest {
                offset: 5,
                limit: 5,
            },
        )
        .unwrap();
    assert_eq!(p1.total, Some(root_children.len() as u64));
    assert_eq!(p1.items.len(), 5.min(root_children.len()));
    let got: Vec<i64> = p1
        .items
        .iter()
        .chain(p2.items.iter())
        .map(|e| e.node.node_id.0)
        .collect();
    let want: Vec<i64> = expected.iter().take(10).map(|e| e.2).collect();
    assert_eq!(got, want);
    for e in &p1.items {
        if e.node.object_type == ObjectType::Directory {
            let s = e.stats.expect("directories carry stats after finalize");
            assert_eq!(
                s.logical_bytes,
                rolled.get(&e.node.node_id.0).map_or(0, |v| v.0)
            );
        } else {
            assert!(e.stats.is_none());
        }
    }
    let by_name = service
        .list_children(
            &scan,
            Some(NodeId(1)),
            SortSpec {
                key: NodeSortKey::Name,
                direction: SortDirection::Asc,
            },
            PageRequest {
                offset: 0,
                limit: 1000,
            },
        )
        .unwrap();
    let names: Vec<String> = by_name
        .items
        .iter()
        .map(|e| e.node.name.to_lowercase())
        .collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
    // Top-level listing (parent = None) yields the root only.
    let top = service
        .list_children(
            &scan,
            None,
            sort,
            PageRequest {
                offset: 0,
                limit: 10,
            },
        )
        .unwrap();
    assert_eq!(top.items.len(), 1);
    assert_eq!(top.items[0].node.node_id, NodeId(1));
    assert_eq!(
        top.items[0].error_count,
        manifest.error_count - spec.detached_errors as u64
    );

    // ---- largest files -----------------------------------------------------
    let mut files: Vec<&FileRecord> = records.iter().filter(|r| is_file(r)).collect();
    files.sort_by(|a, b| {
        b.logical_size
            .cmp(&a.logical_size)
            .then(a.node_id.cmp(&b.node_id))
    });
    let largest = service.largest_files(&scan, None, 10).unwrap();
    assert_eq!(
        largest
            .items
            .iter()
            .map(|e| e.node.node_id)
            .collect::<Vec<_>>(),
        files.iter().take(10).map(|r| r.node_id).collect::<Vec<_>>()
    );
    let largest_sub = service
        .largest_files(&scan, Some(NodeId(*dir_id)), 3)
        .unwrap();
    let mut sub_files: Vec<&FileRecord> = desc.iter().copied().filter(|r| is_file(r)).collect();
    sub_files.sort_by(|a, b| {
        b.logical_size
            .cmp(&a.logical_size)
            .then(a.node_id.cmp(&b.node_id))
    });
    assert_eq!(
        largest_sub
            .items
            .iter()
            .map(|e| e.node.node_id)
            .collect::<Vec<_>>(),
        sub_files
            .iter()
            .take(3)
            .map(|r| r.node_id)
            .collect::<Vec<_>>()
    );

    // ---- extension breakdown ----------------------------------------------
    let mut ext_expect: HashMap<Option<String>, (u64, u64)> = HashMap::new();
    for r in &files {
        let ext = r
            .name
            .rfind('.')
            .filter(|i| *i > 0 && *i + 1 < r.name.len())
            .map(|i| r.name[i + 1..].to_lowercase());
        let e = ext_expect.entry(ext).or_default();
        e.0 += 1;
        e.1 += r.logical_size;
    }
    let ext = service.extension_breakdown(&scan, None, 500).unwrap();
    assert_eq!(ext.items.len(), ext_expect.len());
    for stat in &ext.items {
        let (count, bytes) = ext_expect[&stat.extension];
        assert_eq!(stat.file_count, count, "{:?}", stat.extension);
        assert_eq!(stat.logical_bytes, bytes, "{:?}", stat.extension);
    }
    assert!(ext
        .items
        .windows(2)
        .all(|w| w[0].logical_bytes >= w[1].logical_bytes));
    assert_eq!(
        service
            .extension_breakdown(&scan, None, 3)
            .unwrap()
            .items
            .len(),
        3
    );

    // ---- age breakdown -----------------------------------------------------
    let now = spec.now;
    let thresholds = [30u32, 90, 365, 730];
    let age = service
        .age_breakdown(
            &scan,
            &AgeBreakdownRequest {
                scope: None,
                thresholds_days: vec![],
                now,
            },
        )
        .unwrap();
    assert_eq!(age.buckets.len(), 5);
    let mut expect_buckets = [(0u64, 0u64); 5];
    for r in &files {
        let m = r.modified_at.unwrap();
        let idx = thresholds
            .iter()
            .position(|d| m >= now - i64::from(*d) * DAY_MS)
            .unwrap_or(4);
        expect_buckets[idx].0 += 1;
        expect_buckets[idx].1 += r.logical_size;
    }
    for (b, (count, bytes)) in age.buckets.iter().zip(expect_buckets) {
        assert_eq!((b.file_count, b.logical_bytes), (count, bytes), "{b:?}");
    }
    assert_eq!(age.buckets[4].min_age_days, 730);
    assert_eq!(age.buckets[4].max_age_days, None);
    assert_eq!(age.unknown_file_count, 0);
    let custom = service
        .age_breakdown(
            &scan,
            &AgeBreakdownRequest {
                scope: None,
                thresholds_days: vec![1_000],
                now,
            },
        )
        .unwrap();
    assert_eq!(custom.buckets.len(), 2);
    assert_eq!(
        custom.buckets[1].file_count as usize,
        files
            .iter()
            .filter(|r| r.modified_at.unwrap() < now - 1_000 * DAY_MS)
            .count()
    );

    // ---- owner breakdown ---------------------------------------------------
    let stale_cutoff = now - 365 * DAY_MS;
    let mut owner_expect: HashMap<Option<String>, (u64, u64, u64)> = HashMap::new();
    for r in &files {
        let e = owner_expect.entry(r.owner_sid.clone()).or_default();
        e.0 += 1;
        e.1 += r.logical_size;
        if r.modified_at.unwrap() < stale_cutoff {
            e.2 += r.logical_size;
        }
    }
    let owners = service
        .owner_breakdown(
            &scan,
            &OwnerBreakdownRequest {
                scope: None,
                stale_after_days: 365,
                now,
                limit: 50,
            },
        )
        .unwrap();
    assert_eq!(owners.items.len(), owner_expect.len());
    for o in &owners.items {
        let (count, bytes, stale) = owner_expect[&o.owner_sid];
        assert_eq!(
            (o.file_count, o.logical_bytes, o.stale_logical_bytes),
            (count, bytes, stale)
        );
    }

    // ---- search: composed filters, totals, paging --------------------------
    let request = SearchRequest {
        filter: NodeFilter {
            scope: Some(NodeId(*dir_id)),
            extensions: vec!["PDF".into(), ".jpg".into(), "".into()],
            min_logical_size: Some(1),
            modified_before: Some(now - 30 * DAY_MS),
            ..NodeFilter::default()
        },
        sort: SortSpec {
            key: NodeSortKey::LogicalSize,
            direction: SortDirection::Asc,
        },
        page: PageRequest {
            offset: 0,
            limit: 4,
        },
        include_totals: true,
    };
    let expected_matches: Vec<&FileRecord> = desc
        .iter()
        .copied()
        .filter(|r| is_file(r))
        .filter(|r| {
            let ext = r
                .name
                .rfind('.')
                .filter(|i| *i > 0 && *i + 1 < r.name.len())
                .map(|i| r.name[i + 1..].to_lowercase());
            matches!(ext.as_deref(), Some("pdf") | Some("jpg") | None)
        })
        .filter(|r| r.logical_size >= 1 && r.modified_at.unwrap() < now - 30 * DAY_MS)
        .collect();
    let result = service.search_nodes(&scan, &request).unwrap();
    let totals = result.totals.unwrap();
    assert_eq!(totals.matched as usize, expected_matches.len());
    assert_eq!(
        totals.logical_bytes,
        expected_matches.iter().map(|r| r.logical_size).sum::<u64>()
    );
    assert!(result.page.items.len() <= 4);
    assert!(result
        .page
        .items
        .windows(2)
        .all(|w| w[0].node.logical_size <= w[1].node.logical_size));
    for e in &result.page.items {
        assert!(expected_matches.iter().any(|r| r.node_id == e.node.node_id));
    }
    // Page 2 continues without overlap.
    let page2 = service
        .search_nodes(
            &scan,
            &SearchRequest {
                page: PageRequest {
                    offset: 4,
                    limit: 4,
                },
                ..request.clone()
            },
        )
        .unwrap();
    assert!(page2.totals.is_some());
    for e in &page2.page.items {
        assert!(!result
            .page
            .items
            .iter()
            .any(|f| f.node.node_id == e.node.node_id));
    }

    // Owner + object type + name filters.
    let owner = spec.owners[0].clone();
    let by_owner = service
        .search_nodes(
            &scan,
            &SearchRequest {
                filter: NodeFilter {
                    owner_sids: vec![owner.clone()],
                    object_types: vec![ObjectType::File],
                    name_contains: Some("file-".into()),
                    ..NodeFilter::default()
                },
                sort: SortSpec::default(),
                page: PageRequest {
                    offset: 0,
                    limit: 1000,
                },
                include_totals: true,
            },
        )
        .unwrap();
    let expect_owner = records
        .iter()
        .filter(|r| {
            r.object_type == ObjectType::File
                && r.owner_sid.as_deref() == Some(owner.as_str())
                && r.name.contains("file-")
        })
        .count();
    assert_eq!(by_owner.totals.unwrap().matched as usize, expect_owner);
    assert_eq!(by_owner.page.items.len(), expect_owner);

    // Error-state filter picks exactly the denied directories.
    let with_errors = service
        .search_nodes(
            &scan,
            &SearchRequest {
                filter: NodeFilter {
                    has_errors: Some(true),
                    ..NodeFilter::default()
                },
                sort: SortSpec::default(),
                page: PageRequest {
                    offset: 0,
                    limit: 100,
                },
                include_totals: false,
            },
        )
        .unwrap();
    let denied: std::collections::HashSet<i64> = sink
        .errors
        .iter()
        .filter_map(|e| e.node_id.map(|n| n.0))
        .collect();
    assert_eq!(
        with_errors
            .page
            .items
            .iter()
            .map(|e| e.node.node_id.0)
            .collect::<std::collections::HashSet<_>>(),
        denied
    );
    assert!(with_errors.page.total.is_none(), "totals not requested");

    // ---- errors page -------------------------------------------------------
    let errors = service
        .scan_errors(
            &scan,
            PageRequest {
                offset: 0,
                limit: 2,
            },
        )
        .unwrap();
    assert_eq!(errors.total, Some(manifest.error_count));
    assert_eq!(errors.items.len(), 2);
    let rest = service
        .scan_errors(
            &scan,
            PageRequest {
                offset: 2,
                limit: 100,
            },
        )
        .unwrap();
    assert_eq!(rest.items.len() as u64, manifest.error_count - 2);
    assert!(rest
        .items
        .iter()
        .any(|e| e.node_id.is_none() && e.os_code == Some(2)));
}

#[test]
fn partial_scan_is_readable_while_writing_and_upgrades_after_finalize() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("live.db");
    let db = ScanDb::create(&path, &new_scan("live", "D:\\Data")).unwrap();
    let mut writer = ScanWriter::new(db).unwrap();

    let mut sink = CollectingSink::default();
    generate(&FixtureSpec::tiny(5), &mut sink, 1_000, &ScanControl::new()).unwrap();
    let (first, rest) = sink.records.split_at(120);
    writer.write_records(first).unwrap();

    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));
    let scan = ScanId::new("live");
    let summary = service.scope_summary(&scan, None).unwrap();
    assert!(summary.partial);
    assert_eq!(
        summary.file_count as usize,
        first.iter().filter(|r| is_file(r)).count()
    );
    let children = service
        .list_children(
            &scan,
            Some(NodeId(1)),
            SortSpec::default(),
            PageRequest {
                offset: 0,
                limit: 50,
            },
        )
        .unwrap();
    assert!(children.partial);
    assert!(
        children.items.iter().all(|e| e.stats.is_none()),
        "no rollups before finalize"
    );
    let live_sub = service.scope_summary(&scan, Some(NodeId(1))).unwrap();
    assert_eq!(live_sub.file_count, summary.file_count);
    // Aggregates work before the secondary indexes exist (they are built at finalize).
    let ext = service.extension_breakdown(&scan, None, 10).unwrap();
    assert!(ext.partial && !ext.items.is_empty());
    let owners = service
        .owner_breakdown(
            &scan,
            &OwnerBreakdownRequest {
                scope: None,
                stale_after_days: 365,
                now: 1_760_000_000_000,
                limit: 10,
            },
        )
        .unwrap();
    assert!(owners.partial && !owners.items.is_empty());
    let age = service
        .age_breakdown(
            &scan,
            &AgeBreakdownRequest {
                scope: None,
                thresholds_days: vec![],
                now: 1_760_000_000_000,
            },
        )
        .unwrap();
    assert!(age.partial);
    let index_count = |p: &Path| -> i64 {
        ScanDb::open_read_only(p)
            .unwrap()
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name LIKE 'idx_nodes_%'",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!(
        index_count(&path),
        2,
        "only parent + type/depth indexes during the scan"
    );

    writer.write_records(rest).unwrap();
    writer.finalize(ScanState::Completed, 9).unwrap();
    assert_eq!(
        index_count(&path),
        8,
        "secondary covering indexes (incl. hard-link and directory-parent) built at finalize"
    );
    let summary = service.scope_summary(&scan, None).unwrap();
    assert!(!summary.partial);
    // Root aggregates now go through the covering indexes (INDEXED BY).
    assert!(
        !service
            .extension_breakdown(&scan, None, 10)
            .unwrap()
            .partial
    );
    assert!(
        !service
            .owner_breakdown(
                &scan,
                &OwnerBreakdownRequest {
                    scope: None,
                    stale_after_days: 365,
                    now: 1_760_000_000_000,
                    limit: 10
                },
            )
            .unwrap()
            .partial
    );
    assert!(
        !service
            .age_breakdown(
                &scan,
                &AgeBreakdownRequest {
                    scope: None,
                    thresholds_days: vec![],
                    now: 1_760_000_000_000
                },
            )
            .unwrap()
            .partial
    );
    assert_eq!(
        summary.file_count as usize,
        sink.records.iter().filter(|r| is_file(r)).count()
    );
    let children = service
        .list_children(
            &scan,
            Some(NodeId(1)),
            SortSpec::default(),
            PageRequest {
                offset: 0,
                limit: 50,
            },
        )
        .unwrap();
    assert!(children
        .items
        .iter()
        .filter(|e| e.node.object_type == ObjectType::Directory)
        .all(|e| e.stats.is_some()));
}

#[test]
fn unknown_timestamps_sort_last_in_both_directions() {
    let tmp = tempfile::tempdir().unwrap();
    let db = ScanDb::create(tmp.path().join("ts.db"), &new_scan("ts", "C:\\x")).unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    let stamped = |id: i64, name: &str, ts: Option<i64>| {
        let mut r = named_file(id, name);
        r.modified_at = ts;
        r.created_at = ts;
        r
    };
    writer
        .write_records(&[
            named_file(1, "x"),
            stamped(2, "b.txt", Some(200)),
            stamped(3, "c.txt", None),
            stamped(4, "a.txt", Some(100)),
        ])
        .unwrap();
    writer.finalize(ScanState::Completed, 1).unwrap();
    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));
    let scan = ScanId::new("ts");
    let page = PageRequest {
        offset: 0,
        limit: 10,
    };
    for key in [NodeSortKey::ModifiedAt, NodeSortKey::CreatedAt] {
        for (direction, expected) in [
            (SortDirection::Asc, vec![4, 2, 3]),
            (SortDirection::Desc, vec![2, 4, 3]),
        ] {
            let sort = SortSpec { key, direction };
            // Mixed query (LEFT JOIN directory_stats path).
            let ids: Vec<i64> = service
                .list_children(&scan, Some(NodeId(1)), sort, page)
                .unwrap()
                .items
                .iter()
                .map(|e| e.node.node_id.0)
                .collect();
            assert_eq!(ids, expected, "list_children {key:?} {direction:?}");
            // Files-only query (pick subquery over `nodes` alone).
            let ids: Vec<i64> = service
                .search_nodes(
                    &scan,
                    &SearchRequest {
                        filter: NodeFilter {
                            object_types: vec![ObjectType::File],
                            ..NodeFilter::default()
                        },
                        sort,
                        page,
                        include_totals: false,
                    },
                )
                .unwrap()
                .page
                .items
                .iter()
                .map(|e| e.node.node_id.0)
                .collect();
            assert_eq!(ids, expected, "search_nodes {key:?} {direction:?}");
        }
    }
}

#[test]
fn like_wildcards_in_user_text_are_literal_and_errors_are_typed() {
    let tmp = tempfile::tempdir().unwrap();
    let db = ScanDb::create(tmp.path().join("esc.db"), &new_scan("esc", "C:\\x")).unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    let mk = |id: i64, name: &str| FileRecord {
        node_id: NodeId(id),
        parent_id: (id != 1).then_some(NodeId(1)),
        depth: u32::from(id != 1),
        name: name.into(),
        display_path: format!("C:\\x\\{name}"),
        object_type: if id == 1 {
            ObjectType::Directory
        } else {
            ObjectType::File
        },
        logical_size: 1,
        allocated_size: None,
        created_at: None,
        modified_at: None,
        attributes: None,
        reparse_tag: None,
        owner_sid: None,
        file_identity: None,
        hard_link_count: None,
    };
    writer
        .write_records(&[
            mk(1, "x"),
            mk(2, "50%_off.txt"),
            mk(3, "50xxoff.txt"),
            mk(4, "plain.txt"),
        ])
        .unwrap();
    writer.finalize(ScanState::Completed, 1).unwrap();
    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));
    let scan = ScanId::new("esc");
    let search = |name: &str| {
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        name_contains: Some(name.into()),
                        ..NodeFilter::default()
                    },
                    sort: SortSpec::default(),
                    page: PageRequest {
                        offset: 0,
                        limit: 10,
                    },
                    include_totals: false,
                },
            )
            .unwrap()
            .page
            .items
            .len()
    };
    assert_eq!(search("%_"), 1);
    // Oversized/duplicated IPC lists are collapsed, not turned into huge SQL.
    let many_types = service
        .search_nodes(
            &scan,
            &SearchRequest {
                filter: NodeFilter {
                    object_types: vec![ObjectType::File; 5_000],
                    ..NodeFilter::default()
                },
                sort: SortSpec::default(),
                page: PageRequest {
                    offset: 0,
                    limit: 10,
                },
                include_totals: true,
            },
        )
        .unwrap();
    assert_eq!(many_types.totals.unwrap().matched, 3);
    assert_eq!(
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        extensions: vec!["x".into(); 201],
                        ..NodeFilter::default()
                    },
                    sort: SortSpec::default(),
                    page: PageRequest {
                        offset: 0,
                        limit: 10
                    },
                    include_totals: false,
                },
            )
            .unwrap_err()
            .code,
        "FILTER_TOO_MANY_EXTENSIONS"
    );
    // Extreme timestamps must not overflow.
    service
        .age_breakdown(
            &scan,
            &AgeBreakdownRequest {
                scope: None,
                thresholds_days: vec![u32::MAX],
                now: i64::MIN,
            },
        )
        .unwrap();
    assert_eq!(search("50"), 2);
    assert_eq!(search("off.txt"), 2);

    // Files without modified time land in the unknown bucket.
    let age = service
        .age_breakdown(
            &scan,
            &AgeBreakdownRequest {
                scope: None,
                thresholds_days: vec![],
                now: 0,
            },
        )
        .unwrap();
    assert_eq!(age.unknown_file_count, 3);

    assert_eq!(
        service
            .scope_summary(&ScanId::new("missing"), None)
            .unwrap_err()
            .code,
        "SCAN_DB_NOT_FOUND"
    );
    assert_eq!(
        service
            .scope_summary(&scan, Some(NodeId(999)))
            .unwrap_err()
            .code,
        "NODE_NOT_FOUND"
    );
    assert_eq!(
        service
            .age_breakdown(
                &scan,
                &AgeBreakdownRequest {
                    scope: None,
                    thresholds_days: vec![0],
                    now: 0
                }
            )
            .unwrap_err()
            .code,
        "AGE_THRESHOLDS_INVALID"
    );
    // Page limits are clamped, never rejected.
    let big = service
        .scan_errors(
            &scan,
            PageRequest {
                offset: 0,
                limit: 10_000_000,
            },
        )
        .unwrap();
    assert_eq!(big.total, Some(0));
}

#[test]
fn node_ancestry_returns_root_to_node_chain_and_nothing_else() {
    let tmp = tempfile::tempdir().unwrap();
    let spec = FixtureSpec::tiny(5);
    let (_manifest, collected) = build_scan(tmp.path(), "scan-anc", &spec);
    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));
    let scan = ScanId::new("scan-anc");

    // Deepest file in the fixture.
    let deepest = collected
        .records
        .iter()
        .filter(|r| is_file(r))
        .max_by_key(|r| r.depth)
        .unwrap();
    let chain = service.node_ancestry(&scan, deepest.node_id).unwrap();
    assert_eq!(chain.len() as u32, deepest.depth + 1, "one entry per level");
    assert_eq!(chain.first().unwrap().node.node_id, NodeId(1), "root first");
    assert_eq!(
        chain.last().unwrap().node.node_id,
        deepest.node_id,
        "node last"
    );
    for pair in chain.windows(2) {
        assert_eq!(pair[1].node.parent_id, Some(pair[0].node.node_id));
    }
    // Directories on the chain carry their rollups; the file does not.
    assert!(chain[0].stats.is_some());
    assert!(chain.last().unwrap().stats.is_none());

    let root_only = service.node_ancestry(&scan, NodeId(1)).unwrap();
    assert_eq!(root_only.len(), 1);

    let err = service.node_ancestry(&scan, NodeId(9_999_999)).unwrap_err();
    assert_eq!(err.code, "NODE_NOT_FOUND");
}

// ---------------------------------------------------------------------------
// Phase 07 acceptance: the explorer's request set against the 2M-row fixture
// ---------------------------------------------------------------------------

/// Builds the 2,000,001-row fixture database (TEST_STRATEGY.md §4 "Large")
/// and replays exactly the bounded requests the React workspace issues
/// (`src/features/explorer/hooks.ts` `LIMITS`): tree pages of 100, grid pages
/// of 250 with one COUNT per filter, 40 treemap tiles, 60 extensions, 100
/// owners, error pages of 200, largest 25, breadcrumb ancestry and scope
/// summaries. Prints per-request timings; asserts every result is bounded by
/// what was asked for. Run manually in release:
///
/// ```text
/// cargo test --release --test query_service two_million -- --ignored --nocapture
/// ```
///
/// Seed, batch size and cache path come from `fixtures::bench`, so this shares
/// one database with `examples/query_bench.rs` and with the pipeline benchmark
/// — whichever runs first builds it. Before that they used three different
/// seeds, which made their numbers describe three unrelated databases.
/// Deliberately asserts nothing about wall-clock time: absolute speed
/// assertions are brittle across machines (TEST_STRATEGY.md §5). The timings are
/// printed for a human; regression tracking is the example's JSON report.
#[test]
#[ignore = "2M-row benchmark; run manually with --release --ignored --nocapture"]
fn two_million_row_fixture_answers_the_explorer_request_set_bounded() {
    use omnispace_lib::fixtures::bench;
    use omnispace_lib::query::{AgeBreakdownRequest, OwnerBreakdownRequest};
    use std::time::Instant;

    bench::assert_release_build();
    let spec = FixtureSpec::large(bench::BENCH_SEED);
    // `OMNISPACE_BENCH_DIR=/some/dir` relocates the ~600 MiB database; it
    // defaults to `target/fixtures/` and is reused across runs and across all
    // three benchmarks. The fixture is deterministic in the seed alone.
    let db_path = bench::fixture_path(spec.total_rows());
    let dir = bench::bench_dir();
    let scan_name = bench::scan_id_for(spec.total_rows());
    std::fs::create_dir_all(&dir).unwrap();
    if db_path.exists() {
        println!("fixture: reusing {}", db_path.display());
    } else {
        let started = Instant::now();
        let db = ScanDb::create(&db_path, &new_scan(&scan_name, &spec.root_display_path)).unwrap();
        let mut writer = ScanWriter::new(db).unwrap();
        let manifest = generate(
            &spec,
            &mut writer,
            bench::BENCH_BATCH_SIZE,
            &ScanControl::new(),
        )
        .unwrap();
        writer
            .finalize(ScanState::CompletedWithErrors, 2_000)
            .unwrap();
        println!(
            "fixture: {} rows written+finalized in {:.1?}",
            spec.total_rows(),
            started.elapsed()
        );
        assert_eq!(
            manifest.file_count + manifest.folder_count,
            spec.total_rows()
        );
    }
    let manifest = FixtureManifest {
        file_count: spec.files,
        folder_count: u64::from(spec.directories) + 1,
        ..FixtureManifest::default()
    };

    // `DirLocator` maps `<scan_id>.db`; `scan_id_for` is `fixture_path`'s stem,
    // so both locator styles reach the one shared database.
    let service = SqliteQueryService::new(DirLocator(dir.clone()));
    let scan = ScanId::new(scan_name.clone());
    let now = spec.now;
    let by_size = SortSpec {
        key: NodeSortKey::LogicalSize,
        direction: SortDirection::Desc,
    };
    let page = |offset: u64, limit: u32| PageRequest { offset, limit };
    let mut timings: Vec<(&str, std::time::Duration, usize)> = Vec::new();
    macro_rules! timed {
        ($label:expr, $expr:expr, $len:expr) => {{
            let t = Instant::now();
            let value = $expr;
            let elapsed = t.elapsed();
            let len = $len(&value);
            timings.push(($label, elapsed, len));
            value
        }};
    }

    // Overview: summary cards + tree root + first tree page + treemap tiles + largest files.
    let root_summary = timed!(
        "scope_summary(root)",
        service.scope_summary(&scan, None).unwrap(),
        |_s: &_| 1usize
    );
    // Reparse points count as non-directory entries in the summary.
    assert!(root_summary.file_count >= manifest.file_count);
    let roots = timed!(
        "list_children(None, 1)",
        service
            .list_children(&scan, None, by_size, page(0, 1))
            .unwrap(),
        |p: &omnispace_lib::query::Page<_>| p.items.len()
    );
    assert_eq!(roots.items.len(), 1);
    let root_id = roots.items[0].node.node_id;
    let tree_page = timed!(
        "list_children(root, 100) tree page",
        service
            .list_children(&scan, Some(root_id), by_size, page(0, 100))
            .unwrap(),
        |p: &omnispace_lib::query::Page<_>| p.items.len()
    );
    assert!(tree_page.items.len() <= 100);
    let big_dir = tree_page
        .items
        .iter()
        .find(|e| e.node.object_type == ObjectType::Directory)
        .map(|e| e.node.node_id)
        .unwrap();
    let tiles = timed!(
        "list_children(root, 40) treemap tiles",
        service
            .list_children(&scan, Some(root_id), by_size, page(0, 40))
            .unwrap(),
        |p: &omnispace_lib::query::Page<_>| p.items.len()
    );
    assert!(tiles.items.len() <= 40);
    let largest = timed!(
        "largest_files(root, 25)",
        service.largest_files(&scan, None, 25).unwrap(),
        |b: &omnispace_lib::query::Breakdown<_>| b.items.len()
    );
    assert!(largest.items.len() <= 25);

    // Tree "show more" deep page + a sub-scope summary + breadcrumb ancestry.
    let show_more = timed!(
        "list_children(root, 100 @900) show more",
        service
            .list_children(&scan, Some(root_id), by_size, page(900, 100))
            .unwrap(),
        |p: &omnispace_lib::query::Page<_>| p.items.len()
    );
    assert!(show_more.items.len() <= 100);
    let sub_summary = timed!(
        "scope_summary(dir)",
        service.scope_summary(&scan, Some(big_dir)).unwrap(),
        |_s: &_| 1usize
    );
    assert!(sub_summary.file_count <= root_summary.file_count);
    let deepest = service
        .search_nodes(
            &scan,
            &SearchRequest {
                filter: NodeFilter {
                    object_types: vec![ObjectType::File],
                    ..NodeFilter::default()
                },
                sort: SortSpec {
                    key: NodeSortKey::Path,
                    direction: SortDirection::Desc,
                },
                page: page(0, 1),
                include_totals: false,
            },
        )
        .unwrap()
        .page
        .items
        .remove(0);
    let ancestry = timed!(
        "node_ancestry(deep file)",
        service.node_ancestry(&scan, deepest.node.node_id).unwrap(),
        |v: &Vec<_>| v.len()
    );
    assert!(ancestry.len() <= 512);

    // Files grid: page 0 with totals (one COUNT), page 1 without, filtered page.
    // The grid's default: files only, whole scan (no scope CTE), size desc.
    let grid_files = timed!(
        "search_nodes(no scope, files only, 250, totals) [grid default]",
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        object_types: vec![ObjectType::File],
                        ..NodeFilter::default()
                    },
                    sort: by_size,
                    page: page(0, 250),
                    include_totals: true,
                },
            )
            .unwrap(),
        |r: &omnispace_lib::query::SearchResult| r.page.items.len()
    );
    assert!(grid_files.page.items.len() <= 250);
    let grid_files_dir = timed!(
        "search_nodes(scope=dir, files only, 250, totals)",
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        scope: Some(big_dir),
                        object_types: vec![ObjectType::File],
                        ..NodeFilter::default()
                    },
                    sort: by_size,
                    page: page(0, 250),
                    include_totals: true,
                },
            )
            .unwrap(),
        |r: &omnispace_lib::query::SearchResult| r.page.items.len()
    );
    assert!(grid_files_dir.page.items.len() <= 250);
    let grid_first = timed!(
        "search_nodes(scope=root, files+folders, 250, totals)",
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        scope: Some(root_id),
                        ..NodeFilter::default()
                    },
                    sort: by_size,
                    page: page(0, 250),
                    include_totals: true,
                },
            )
            .unwrap(),
        |r: &omnispace_lib::query::SearchResult| r.page.items.len()
    );
    assert!(grid_first.page.items.len() <= 250);
    assert_eq!(
        grid_first.totals.as_ref().unwrap().matched,
        spec.total_rows() - 1
    );
    let grid_second = timed!(
        "search_nodes(scope=root, files+folders, 250 @250)",
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        scope: Some(root_id),
                        ..NodeFilter::default()
                    },
                    sort: by_size,
                    page: page(250, 250),
                    include_totals: false,
                },
            )
            .unwrap(),
        |r: &omnispace_lib::query::SearchResult| r.page.items.len()
    );
    assert!(grid_second.page.items.len() <= 250);
    let filtered = timed!(
        "search_nodes(scope=dir, ext=[dll], older 365d, sort modified, totals)",
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        scope: Some(big_dir),
                        extensions: vec!["dll".into()],
                        modified_before: Some(now - 365 * DAY_MS),
                        object_types: vec![ObjectType::File],
                        ..NodeFilter::default()
                    },
                    sort: SortSpec {
                        key: NodeSortKey::ModifiedAt,
                        direction: SortDirection::Desc,
                    },
                    page: page(0, 250),
                    include_totals: true,
                },
            )
            .unwrap(),
        |r: &omnispace_lib::query::SearchResult| r.page.items.len()
    );
    assert!(filtered.page.items.len() <= 250);
    let by_name = timed!(
        "search_nodes(no scope, files only, name contains 'report', 250, totals)",
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        object_types: vec![ObjectType::File],
                        name_contains: Some("report".into()),
                        ..NodeFilter::default()
                    },
                    sort: by_size,
                    page: page(0, 250),
                    include_totals: true,
                },
            )
            .unwrap(),
        |r: &omnispace_lib::query::SearchResult| r.page.items.len()
    );
    assert!(by_name.page.items.len() <= 250);

    // Analytics views.
    let ext = timed!(
        "extension_breakdown(root, 60)",
        service.extension_breakdown(&scan, None, 60).unwrap(),
        |b: &omnispace_lib::query::Breakdown<_>| b.items.len()
    );
    assert!(ext.items.len() <= 60);
    let ext_sub = timed!(
        "extension_breakdown(dir, 60)",
        service
            .extension_breakdown(&scan, Some(big_dir), 60)
            .unwrap(),
        |b: &omnispace_lib::query::Breakdown<_>| b.items.len()
    );
    assert!(ext_sub.items.len() <= 60);
    let age = timed!(
        "age_breakdown(root, default buckets)",
        service
            .age_breakdown(
                &scan,
                &AgeBreakdownRequest {
                    scope: None,
                    thresholds_days: vec![],
                    now,
                },
            )
            .unwrap(),
        |a: &omnispace_lib::query::AgeBreakdown| a.buckets.len()
    );
    assert_eq!(age.buckets.len(), 5);
    let age_custom = timed!(
        "age_breakdown(root, older than 200d)",
        service
            .age_breakdown(
                &scan,
                &AgeBreakdownRequest {
                    scope: None,
                    thresholds_days: vec![200],
                    now,
                },
            )
            .unwrap(),
        |a: &omnispace_lib::query::AgeBreakdown| a.buckets.len()
    );
    assert_eq!(age_custom.buckets.len(), 2);
    let owners = timed!(
        "owner_breakdown(root, stale 365d, 100)",
        service
            .owner_breakdown(
                &scan,
                &OwnerBreakdownRequest {
                    scope: None,
                    stale_after_days: 365,
                    now,
                    limit: 100,
                },
            )
            .unwrap(),
        |b: &omnispace_lib::query::Breakdown<_>| b.items.len()
    );
    assert!(owners.items.len() <= 100);
    let owners_bucket = timed!(
        "owner_breakdown(dir, stale 90d, 8) age-bucket owners",
        service
            .owner_breakdown(
                &scan,
                &OwnerBreakdownRequest {
                    scope: Some(big_dir),
                    stale_after_days: 90,
                    now,
                    limit: 8,
                },
            )
            .unwrap(),
        |b: &omnispace_lib::query::Breakdown<_>| b.items.len()
    );
    assert!(owners_bucket.items.len() <= 8);
    let errors = timed!(
        "scan_errors(200)",
        service.scan_errors(&scan, page(0, 200)).unwrap(),
        |p: &omnispace_lib::query::Page<_>| p.items.len()
    );
    assert!(errors.items.len() <= 200);

    println!("\n{:<70} {:>10} {:>6}", "request", "elapsed", "rows");
    for (label, elapsed, rows) in &timings {
        println!("{label:<70} {elapsed:>10.1?} {rows:>6}");
    }
    let slowest = timings.iter().map(|t| t.1).max().unwrap();
    println!("slowest request: {slowest:.1?}");
    // Every result is bounded by what the UI asked for; nothing returned "all rows".
    assert!(timings.iter().all(|t| t.2 <= 250));
}

/// Every scoped query starts with the same recursive CTE. It must run entirely
/// inside a covering index once the scan is finalized: without
/// `idx_nodes_dir_parent` the recursion reads the table row of *every* child
/// just to test `object_type`, which is 3.25 s instead of 0.047 s for the whole
/// tree of the 2M-row fixture (docs/adr/ADR-003).
#[test]
fn the_subtree_cte_of_a_finalized_scan_runs_inside_a_covering_index() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let spec = FixtureSpec::tiny(11);

    // While the scan is running there are no secondary indexes at all, so the
    // planner must be steered away from `idx_nodes_type_depth` by hand.
    let db = ScanDb::create(
        dir.join("cte.db"),
        &new_scan("cte", &spec.root_display_path),
    )
    .unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    generate(&spec, &mut writer, 97, &ScanControl::new()).unwrap();
    assert!(
        !index_exists(writer.db().connection(), "idx_nodes_dir_parent"),
        "secondary indexes are only built at finalize"
    );
    writer.finalize(ScanState::Completed, 2_000).unwrap();

    let db = ScanDb::open_read_only(dir.join("cte.db")).unwrap();
    assert!(index_exists(db.connection(), "idx_nodes_dir_parent"));
    let plan = query_plan(
        db.connection(),
        "WITH RECURSIVE sub(id) AS (
            SELECT 1 UNION ALL
            SELECT n2.id FROM nodes n2 JOIN sub ON n2.parent_id = sub.id WHERE n2.object_type = 1
         ) SELECT COUNT(*) FROM sub",
    );
    assert!(
        plan.contains("COVERING INDEX idx_nodes_dir_parent"),
        "the subtree recursion must stay inside the index; plan was:\n{plan}"
    );

    // The scoped queries themselves still answer correctly through it.
    let service = SqliteQueryService::new(DirLocator(dir));
    let scan = ScanId::new("cte");
    let root_summary = service.scope_summary(&scan, None).unwrap();
    let scoped = service.scope_summary(&scan, Some(NodeId(1))).unwrap();
    assert_eq!(scoped.file_count, root_summary.file_count);
    assert_eq!(scoped.logical_bytes, root_summary.logical_bytes);
}

fn index_exists(conn: &rusqlite::Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
        [name],
        |r| r.get::<_, i64>(0),
    )
    .unwrap()
        > 0
}

fn query_plan(conn: &rusqlite::Connection, sql: &str) -> String {
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(3))
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    rows.join("\n")
}

/// The query service caches one open connection per scan. Each holds a file
/// handle and up to 64 MiB of SQLite page cache, so browsing many scans in one
/// session must not grow it without limit (PRD PR-2).
#[test]
fn open_scan_connections_are_bounded_however_many_scans_are_queried() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let ids: Vec<String> = (0..12).map(|i| format!("scan-{i}")).collect();
    for (i, id) in ids.iter().enumerate() {
        build_scan(&dir, id, &FixtureSpec::tiny(20 + i as u64));
    }

    let service = SqliteQueryService::new(DirLocator(dir));
    for id in &ids {
        let scan = ScanId::new(id.clone());
        // Every scan still answers correctly, cached or reopened.
        assert!(service.scope_summary(&scan, None).unwrap().file_count > 0);
        assert!(
            service.cached_connections() <= 4,
            "connection cache grew unbounded"
        );
    }
    assert_eq!(service.cached_connections(), 4);

    // Re-querying an evicted scan simply reopens it.
    let first = ScanId::new(ids[0].clone());
    assert!(service.scope_summary(&first, None).unwrap().file_count > 0);
    assert!(service.cached_connections() <= 4);
}

// ---- trigram (FTS5) substring search, issue #19 ---------------------------

/// A file record under root `1` at `C:\x\<name>`, for the substring tests.
fn named_file(id: i64, name: &str) -> FileRecord {
    FileRecord {
        node_id: NodeId(id),
        parent_id: (id != 1).then_some(NodeId(1)),
        depth: u32::from(id != 1),
        name: name.into(),
        display_path: format!("C:\\x\\{name}"),
        object_type: if id == 1 {
            ObjectType::Directory
        } else {
            ObjectType::File
        },
        logical_size: 1,
        allocated_size: None,
        created_at: None,
        modified_at: None,
        attributes: None,
        reparse_tag: None,
        owner_sid: None,
        file_identity: None,
        hard_link_count: None,
    }
}

const SUBSTRING_NAMES: &[&str] = &[
    "x",
    "Quarterly Report.xlsx",
    "REPORT-final.doc",
    "report",
    "rep",
    "50%_off.txt",
    "50xxoff.txt",
    "100%.txt",
    "bang!bang.txt",
    "say \"hi\".txt",
    "Élan été.txt",
    "ÉLAN.txt",
    "elan.txt",
    "a_b_c.txt",
    "abc.txt",
    "straße.txt",
    "STRASSE.txt",
];

/// Search terms that between them exercise LIKE's specials (`%`, `_`, `!`),
/// FTS5's special (`"`), ASCII and non-ASCII case, and lengths on both sides
/// of the trigram minimum.
const SUBSTRING_TERMS: &[&str] = &[
    "report",
    "REPORT",
    "Report",
    "rep",
    "re",
    "r",
    "ort.x",
    "50%",
    "%_",
    "%",
    "_",
    "!",
    "\"hi\"",
    "hi\"",
    "été",
    "ÉTÉ",
    "Élan",
    "élan",
    "ELAN",
    "a_b",
    "abc",
    "xxo",
    "aße",
    "ASSE",
    "x",
    ".txt",
    "nothing-here",
    "\\x\\",
    "c:\\x\\5",
];

fn build_substring_scan(dir: &Path, id: &str) -> PathBuf {
    let path = dir.join(format!("{id}.db"));
    let db = ScanDb::create(&path, &new_scan(id, "C:\\x")).unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    let records: Vec<FileRecord> = SUBSTRING_NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| named_file(i as i64 + 1, name))
        .collect();
    writer.write_records(&records).unwrap();
    writer.finalize(ScanState::Completed, 1).unwrap();
    path
}

fn search_ids(service: &SqliteQueryService, scan: &ScanId, filter: NodeFilter) -> Vec<i64> {
    let mut ids: Vec<i64> = service
        .search_nodes(
            scan,
            &SearchRequest {
                filter,
                sort: SortSpec::default(),
                page: PageRequest {
                    offset: 0,
                    limit: 1_000,
                },
                include_totals: true,
            },
        )
        .unwrap()
        .page
        .items
        .iter()
        .map(|e| e.node.node_id.0)
        .collect();
    ids.sort_unstable();
    ids
}

fn set_fts_ready(path: &Path, ready: bool) {
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute(
        "UPDATE scan_metadata SET fts_ready = ?1",
        [i64::from(ready)],
    )
    .unwrap();
}

/// What `LIKE '%term%'` means: substring match, case-insensitive for ASCII
/// letters only. Computed here without SQLite so both paths are checked
/// against something independent, not just against each other.
fn expected_ids(term: &str, column: impl Fn(&FileRecord) -> String) -> Vec<i64> {
    let needle = term.to_ascii_lowercase();
    let mut ids: Vec<i64> = SUBSTRING_NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| named_file(i as i64 + 1, name))
        .filter(|r| column(r).to_ascii_lowercase().contains(&needle))
        .map(|r| r.node_id.0)
        .collect();
    ids.sort_unstable();
    ids
}

/// The trigram index narrows candidates; the `LIKE` predicate decides. Both
/// paths must return exactly the rows `LIKE` alone would, for every term.
#[test]
fn indexed_and_unindexed_substring_search_return_identical_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let path = build_substring_scan(tmp.path(), "parity");
    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));
    let scan = ScanId::new("parity");
    assert!(
        ScanDb::open_read_only(&path)
            .unwrap()
            .metadata()
            .unwrap()
            .fts_ready
    );

    for term in SUBSTRING_TERMS {
        let by_name = NodeFilter {
            name_contains: Some((*term).into()),
            ..NodeFilter::default()
        };
        let by_path = NodeFilter {
            path_contains: Some((*term).into()),
            ..NodeFilter::default()
        };
        set_fts_ready(&path, true);
        let fts_name = search_ids(&service, &scan, by_name.clone());
        let fts_path = search_ids(&service, &scan, by_path.clone());
        set_fts_ready(&path, false);
        let like_name = search_ids(&service, &scan, by_name);
        let like_path = search_ids(&service, &scan, by_path);

        let want_name = expected_ids(term, |r| r.name.clone());
        let want_path = expected_ids(term, |r| r.display_path.clone());
        assert_eq!(fts_name, want_name, "name contains {term:?} via the index");
        assert_eq!(like_name, want_name, "name contains {term:?} via LIKE");
        assert_eq!(fts_path, want_path, "path contains {term:?} via the index");
        assert_eq!(like_path, want_path, "path contains {term:?} via LIKE");
    }
}

/// Proves which branch actually ran, from the outside: empty the index while
/// leaving `fts_ready = 1`. A search that consults the index then finds
/// nothing; one that scans with `LIKE` still finds the rows.
#[test]
fn substring_search_consults_the_index_only_when_ready_and_the_term_has_a_trigram() {
    let tmp = tempfile::tempdir().unwrap();
    let path = build_substring_scan(tmp.path(), "route");
    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));
    let scan = ScanId::new("route");
    let name = |t: &str| NodeFilter {
        name_contains: Some(t.into()),
        ..NodeFilter::default()
    };
    let path_filter = |t: &str| NodeFilter {
        path_contains: Some(t.into()),
        ..NodeFilter::default()
    };
    let path_prefix = |t: &str| NodeFilter {
        path_starts_with: Some(t.into()),
        ..NodeFilter::default()
    };

    let via_index = search_ids(&service, &scan, name("report"));
    assert_eq!(via_index.len(), 3);

    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("INSERT INTO nodes_fts(nodes_fts) VALUES('delete-all')")
            .unwrap();
    }
    // Ready flag still set, index now empty: the index was consulted.
    assert!(search_ids(&service, &scan, name("report")).is_empty());
    assert!(search_ids(&service, &scan, path_filter("x\\rep")).is_empty());
    // Two characters have no trigram: LIKE, unaffected by the empty index.
    assert_eq!(search_ids(&service, &scan, name("re")).len(), 4);
    // Prefix search never uses the index (LIKE is ASCII case-insensitive).
    assert_eq!(
        search_ids(&service, &scan, path_prefix("C:\\x\\rep")).len(),
        3
    );

    // Not ready (running scan, or migrated from schema 2): LIKE for any length.
    set_fts_ready(&path, false);
    assert_eq!(search_ids(&service, &scan, name("report")), via_index);
    assert_eq!(search_ids(&service, &scan, path_filter("x\\rep")).len(), 3);
}

/// The SQL shape the service emits reaches the virtual table's index once, as
/// a materialised list, rather than probing the index per `nodes` row. (How
/// the planner then joins the list back to `nodes` depends on table size --
/// a bloom-filtered scan here, a rowid lookup on the 2M fixture; the
/// benchmark example prints that plan.)
#[test]
fn the_indexed_substring_filter_is_planned_as_one_fts_probe() {
    let tmp = tempfile::tempdir().unwrap();
    let path = build_substring_scan(tmp.path(), "plan");
    let db = ScanDb::open_read_only(&path).unwrap();
    let plan = query_plan(
        db.connection(),
        "SELECT n.id FROM nodes n
         WHERE n.id IN (SELECT rowid FROM nodes_fts
                        WHERE nodes_fts MATCH 'name:\"rep\" AND name:\"epo\" AND name:\"por\" AND name:\"ort\"')
           AND n.name LIKE '%report%' ESCAPE '!'",
    );
    assert!(
        plan.contains("VIRTUAL TABLE INDEX") && plan.contains("nodes_fts"),
        "the trigram index must drive the query; plan was:\n{plan}"
    );
    assert!(
        plan.contains("LIST SUBQUERY"),
        "the index must be consulted once, not per row; plan was:\n{plan}"
    );
}

/// A database finalized at schema 2 (any scan from before this index existed)
/// gains an empty `nodes_fts` on its first read/write open. Its searches must
/// keep answering through `LIKE` until finalize fills the index.
#[test]
fn a_schema_2_database_searches_by_like_until_it_is_finalized_again() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let (_, collected) = build_scan(&dir, "v2", &FixtureSpec::tiny(19));
    let path = dir.join("v2.db");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TABLE nodes_fts;
             ALTER TABLE scan_metadata DROP COLUMN fts_ready;",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
    }
    // Read-only handles refuse an old schema; a read/write open migrates.
    assert_eq!(
        ScanDb::open_read_only(&path).unwrap_err().code,
        "SCAN_DB_SCHEMA_OUTDATED"
    );
    let migrated = ScanDb::open(&path).unwrap();
    let meta = migrated.metadata().unwrap();
    assert!(meta.aggregates_ready && !meta.fts_ready);
    drop(migrated);

    let expected = collected
        .records
        .iter()
        .filter(|r| r.name.contains("file-"))
        .count();
    assert!(expected > 0);
    let service = SqliteQueryService::new(DirLocator(dir.clone()));
    let scan = ScanId::new("v2");
    let filter = NodeFilter {
        name_contains: Some("file-".into()),
        ..NodeFilter::default()
    };
    assert_eq!(search_ids(&service, &scan, filter.clone()).len(), expected);

    // Finalize is idempotent and fills the index; the answer does not change.
    let writer = ScanWriter::resume(ScanDb::open(&path).unwrap()).unwrap();
    let db = writer.finalize(ScanState::CompletedWithErrors, 3).unwrap();
    assert!(db.metadata().unwrap().fts_ready);
    drop(db);
    assert_eq!(search_ids(&service, &scan, filter).len(), expected);
}
