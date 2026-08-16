//! Database integration tests (TEST_STRATEGY.md §2 "Database integration"):
//! migrations, batch insert, rollups, filter/sort/paging — all verified against
//! expectations computed independently from the generated fixture records.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::thread;

use omnispace_lib::db::{NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    CancellationToken, FileRecord, NodeId, ObjectType, ScanId, ScanProfile, ScanState, TargetKind,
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
    let manifest = generate(spec, &mut writer, 97, &CancellationToken::new()).unwrap();
    writer
        .finalize(ScanState::CompletedWithErrors, 2_000)
        .unwrap();

    let mut collected = CollectingSink::default();
    let again = generate(spec, &mut collected, 1_000, &CancellationToken::new()).unwrap();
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
                let manifest =
                    generate(&spec, &mut writer, 500, &CancellationToken::new()).unwrap();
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
    generate(
        &FixtureSpec::tiny(5),
        &mut sink,
        1_000,
        &CancellationToken::new(),
    )
    .unwrap();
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
        7,
        "secondary covering indexes (incl. hard-link) built at finalize"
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
