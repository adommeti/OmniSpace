//! Query benchmark on a 2,000,000-row synthetic scan database.
//!
//! ```text
//! cargo run --release --example query_bench            # 2M rows (default)
//! cargo run --release --example query_bench -- 100000  # custom file count
//! ```
//!
//! The database is generated once into `target/fixtures/` (git-ignored) and
//! reused. Prints wall-clock timings for the TEST_STRATEGY.md §6 benchmark set
//! plus `EXPLAIN QUERY PLAN` for the representative statement shapes so index
//! decisions stay evidence-based (docs/adr/ADR-003).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::time::Instant;

use omnispace_lib::db::{NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    CancellationToken, NodeId, ScanId, ScanProfile, ScanState, TargetKind,
};
use omnispace_lib::fixtures::{generate, FixtureSpec};
use omnispace_lib::query::{
    AgeBreakdownRequest, NodeFilter, NodeSortKey, OwnerBreakdownRequest, PageRequest, QueryService,
    ScanDbLocator, SearchRequest, SortDirection, SortSpec, SqliteQueryService,
};

struct FileLocator(PathBuf);
impl ScanDbLocator for FileLocator {
    fn locate(&self, _: &ScanId) -> omnispace_lib::AppResult<PathBuf> {
        Ok(self.0.clone())
    }
}

fn main() {
    let files: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(1_920_000);
    let mut spec = FixtureSpec::large(2026);
    spec.files = files;
    spec.directories = (files / 24).clamp(10, 80_000) as u32;

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("fixtures");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("bench-{}.db", spec.total_rows()));

    if !path.exists() {
        println!(
            "generating {} rows into {}",
            spec.total_rows(),
            path.display()
        );
        let started = Instant::now();
        let db = ScanDb::create(
            &path,
            &NewScan {
                scan_id: ScanId::new("bench"),
                root_display_path: spec.root_display_path.clone(),
                root_internal_path: format!("\\\\?\\{}", spec.root_display_path),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Admin,
                started_at: 0,
                filesystem_type: Some("NTFS".into()),
                volume_identity: None,
            },
        )
        .unwrap();
        let mut writer = ScanWriter::new(db).unwrap();
        let manifest = generate(&spec, &mut writer, 5_000, &CancellationToken::new()).unwrap();
        let write_secs = started.elapsed().as_secs_f64();
        let fin = Instant::now();
        writer.finalize(ScanState::CompletedWithErrors, 1).unwrap();
        println!(
            "wrote {} rows in {:.1}s ({:.0} rows/s); finalize (rollups) {:.1}s; errors {}",
            spec.total_rows(),
            write_secs,
            spec.total_rows() as f64 / write_secs,
            fin.elapsed().as_secs_f64(),
            manifest.error_count
        );
    } else {
        println!("reusing {}", path.display());
    }
    let size_mb = std::fs::metadata(&path).unwrap().len() as f64 / 1_048_576.0;
    println!("db size {size_mb:.0} MiB");

    let service = SqliteQueryService::new(FileLocator(path.clone()));
    let scan = ScanId::new("bench");
    let now = spec.now;

    // A mid-size directory to use as subtree scope: first child of root.
    let first_child = service
        .list_children(
            &scan,
            Some(NodeId(1)),
            SortSpec::default(),
            PageRequest {
                offset: 0,
                limit: 1,
            },
        )
        .unwrap()
        .items
        .first()
        .map(|e| e.node.node_id)
        .unwrap_or(NodeId(1));

    let time = |label: &str, f: &dyn Fn()| {
        // warm + 3 measured runs; report median.
        f();
        let mut samples: Vec<f64> = (0..3)
            .map(|_| {
                let t = Instant::now();
                f();
                t.elapsed().as_secs_f64() * 1000.0
            })
            .collect();
        samples.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!("{label:<48} {:>8.1} ms", samples[1]);
    };

    time("children of root (size desc, 100)", &|| {
        service
            .list_children(
                &scan,
                Some(NodeId(1)),
                SortSpec::default(),
                PageRequest {
                    offset: 0,
                    limit: 100,
                },
            )
            .unwrap();
    });
    time("children of subdir (name asc, page 3)", &|| {
        service
            .list_children(
                &scan,
                Some(first_child),
                SortSpec {
                    key: NodeSortKey::Name,
                    direction: SortDirection::Asc,
                },
                PageRequest {
                    offset: 200,
                    limit: 100,
                },
            )
            .unwrap();
    });
    time("scope summary (root)", &|| {
        service.scope_summary(&scan, None).unwrap();
    });
    time("scope summary (subdir)", &|| {
        service.scope_summary(&scan, Some(first_child)).unwrap();
    });
    time("top 100 files (root)", &|| {
        service.largest_files(&scan, None, 100).unwrap();
    });
    time("top 100 files (subdir)", &|| {
        service
            .largest_files(&scan, Some(first_child), 100)
            .unwrap();
    });
    time("extension breakdown (root)", &|| {
        service.extension_breakdown(&scan, None, 50).unwrap();
    });
    time("extension breakdown (subdir)", &|| {
        service
            .extension_breakdown(&scan, Some(first_child), 50)
            .unwrap();
    });
    time("age buckets (root)", &|| {
        service
            .age_breakdown(
                &scan,
                &AgeBreakdownRequest {
                    scope: None,
                    thresholds_days: vec![],
                    now,
                },
            )
            .unwrap();
    });
    time("owner stale ranking (root)", &|| {
        service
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
    });
    time("search ext=pdf,size>1MiB sort size (page 1)", &|| {
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        extensions: vec!["pdf".into()],
                        min_logical_size: Some(1 << 20),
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
    });
    time("search same + totals", &|| {
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        extensions: vec!["pdf".into()],
                        min_logical_size: Some(1 << 20),
                        ..NodeFilter::default()
                    },
                    sort: SortSpec::default(),
                    page: PageRequest {
                        offset: 0,
                        limit: 100,
                    },
                    include_totals: true,
                },
            )
            .unwrap();
    });
    time("search owner + modified<1y sort modified", &|| {
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        owner_sids: vec![spec.owners[1].clone()],
                        modified_before: Some(now - 365 * 86_400_000),
                        ..NodeFilter::default()
                    },
                    sort: SortSpec {
                        key: NodeSortKey::ModifiedAt,
                        direction: SortDirection::Desc,
                    },
                    page: PageRequest {
                        offset: 0,
                        limit: 100,
                    },
                    include_totals: false,
                },
            )
            .unwrap();
    });
    time("search name contains 'report' (page 1)", &|| {
        service
            .search_nodes(
                &scan,
                &SearchRequest {
                    filter: NodeFilter {
                        name_contains: Some("report".into()),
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
    });
    time("scan errors page", &|| {
        service
            .scan_errors(
                &scan,
                PageRequest {
                    offset: 0,
                    limit: 100,
                },
            )
            .unwrap();
    });

    // ---- query plans ---------------------------------------------------------
    let db = ScanDb::open_read_only(&path).unwrap();
    let conn = db.connection();
    let plans: &[(&str, &str)] = &[
        ("children sorted by size", "SELECT n.id FROM nodes n LEFT JOIN directory_stats s ON s.node_id = n.id WHERE n.parent_id = 1 ORDER BY COALESCE(s.logical_bytes, n.logical_size) DESC LIMIT 100"),
        ("top files root", "SELECT n.id FROM nodes n WHERE n.object_type <> 1 ORDER BY n.logical_size DESC, n.id LIMIT 100"),
        ("top files subtree", "WITH RECURSIVE sub(id) AS (SELECT 2 UNION ALL SELECT n2.id FROM nodes n2 JOIN sub ON n2.parent_id = sub.id WHERE +n2.object_type = 1) SELECT n.id FROM nodes n WHERE n.parent_id IN (SELECT id FROM sub) AND n.object_type <> 1 ORDER BY n.logical_size DESC LIMIT 100"),
        ("extension breakdown (root, hinted)", "SELECT n.extension, COUNT(*), SUM(n.logical_size) FROM nodes n INDEXED BY idx_nodes_extension WHERE n.object_type <> 1 GROUP BY n.extension ORDER BY 3 DESC LIMIT 50"),
        ("age buckets (root, hinted)", "SELECT CASE WHEN n.modified_at IS NULL THEN -1 WHEN n.modified_at >= 1 THEN 0 ELSE 1 END b, COUNT(*), SUM(n.logical_size) FROM nodes n INDEXED BY idx_nodes_modified WHERE n.object_type <> 1 GROUP BY b"),
        ("age buckets (root, planner's own choice — non-covering!)", "SELECT CASE WHEN n.modified_at IS NULL THEN -1 WHEN n.modified_at >= 1 THEN 0 ELSE 1 END b, COUNT(*), SUM(n.logical_size) FROM nodes n WHERE n.object_type <> 1 GROUP BY b"),
        ("owner breakdown (root, hinted)", "SELECT n.owner_sid, COUNT(*), SUM(n.logical_size) FROM nodes n INDEXED BY idx_nodes_owner WHERE n.object_type <> 1 GROUP BY n.owner_sid ORDER BY 3 DESC LIMIT 50"),
        ("subtree extension breakdown", "WITH RECURSIVE sub(id) AS (SELECT 2 UNION ALL SELECT n2.id FROM nodes n2 JOIN sub ON n2.parent_id = sub.id WHERE +n2.object_type = 1) SELECT n.extension, COUNT(*), SUM(n.logical_size) FROM nodes n WHERE n.parent_id IN (SELECT id FROM sub) AND n.object_type <> 1 GROUP BY n.extension"),
        ("search ext + size", "SELECT n.id FROM nodes n LEFT JOIN directory_stats s ON s.node_id = n.id WHERE n.extension IN ('pdf') AND n.logical_size >= 1048576 ORDER BY COALESCE(s.logical_bytes, n.logical_size) DESC LIMIT 100"),
        ("search owner + modified", "SELECT n.id FROM nodes n LEFT JOIN directory_stats s ON s.node_id = n.id WHERE n.owner_sid IN ('x') AND n.modified_at < 5 ORDER BY n.modified_at DESC LIMIT 100"),
        ("errors by node (correlated)", "SELECT COUNT(*) FROM scan_errors e WHERE e.node_id = 5"),
    ];
    println!("\nEXPLAIN QUERY PLAN");
    for (label, sql) in plans {
        println!("-- {label}");
        let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap());
        for line in rows {
            println!("   {line}");
        }
    }
}
