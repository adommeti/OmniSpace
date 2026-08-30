//! Benchmark on a 2,000,001-row synthetic scan database (TEST_STRATEGY.md §5–6).
//!
//! ```text
//! cargo run --release --example query_bench            # 2M rows (default)
//! cargo run --release --example query_bench -- 100000  # custom file count
//!
//! OMNISPACE_BENCH_SAMPLES=50 OMNISPACE_BENCH_JSON=/tmp/bench.json \
//!     cargo run --release --example query_bench
//! ```
//!
//! The database is generated once into `target/fixtures/` (git-ignored, ~600 MiB
//! at 2M rows) and reused. Seed, batch size and cache path all come from
//! `omnispace_lib::fixtures::bench`, so this example, the ignored query test and
//! the ignored pipeline test all describe the *same* database.
//!
//! What it measures, in order:
//!   1. write throughput (rows/s, batches/s) and finalize time — build runs only
//!   2. the 16 query shapes, p50/p95 over `OMNISPACE_BENCH_SAMPLES` runs
//!   3. process RSS after build and after the query set
//!   4. owner enrichment nodes/s over all 2M rows
//!   5. SHA-256 fingerprint and content-hash throughput (synthetic, single file)
//!   6. `EXPLAIN QUERY PLAN` for the representative statement shapes
//!
//! Index decisions are recorded in `docs/adr/ADR-003`; results in
//! `docs/BENCHMARKS.md`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

use omnispace_lib::db::{NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    CancellationToken, NodeId, ScanControl, ScanId, ScanProfile, ScanState, TargetKind,
};
use omnispace_lib::duplicates::hash::{self, Expected};
use omnispace_lib::enrichment::{
    enrich_owners, MockOwnerEnricher, MockSidResolver, OwnerEnrichmentConfig,
};
use omnispace_lib::fixtures::bench::{self, BenchReport, Samples};
use omnispace_lib::fixtures::{generate, FixtureSpec, Rng};
use omnispace_lib::query::{
    AgeBreakdownRequest, NodeFilter, NodeSortKey, OwnerBreakdownRequest, PageRequest, QueryService,
    ScanDbLocator, SearchRequest, SortDirection, SortSpec, SqliteQueryService,
};

/// Bytes of synthetic data hashed for the duplicate-throughput measurement.
const HASH_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Fingerprint window, matching `DuplicateResourceConfig`'s shipped default.
const FINGERPRINT_BLOCK: usize = 64 * 1024;
/// Read buffer, matching `DuplicateResourceConfig`'s shipped default.
const READ_BUFFER: usize = 1024 * 1024;

struct FileLocator(PathBuf);
impl ScanDbLocator for FileLocator {
    fn locate(&self, _: &ScanId) -> omnispace_lib::AppResult<PathBuf> {
        Ok(self.0.clone())
    }
}

/// Time `f` `samples` times after one excluded warmup run, and file the result.
///
/// The warmup is excluded deliberately: the first execution pays for SQLite
/// statement preparation and cold page cache, which is a real cost but not the
/// steady-state cost the workspace experiences while a user browses a scan.
fn bench_query(report: &mut BenchReport, samples: usize, label: &str, f: &dyn Fn()) {
    f();
    let mut s = Samples::new();
    for _ in 0..samples {
        let t = Instant::now();
        f();
        s.record(t.elapsed());
    }
    println!(
        "{label:<58} p50 {:>9.2} ms   p95 {:>9.2} ms",
        s.p50(),
        s.p95()
    );
    report.push(label, "ms", &s);
}

fn record_rss(report: &mut BenchReport, label: &str) {
    match bench::rss_bytes() {
        Some(bytes) => {
            let mib = bytes as f64 / 1_048_576.0;
            println!("{label:<58} {mib:>9.1} MiB");
            report.push_single(label, "MiB", mib, None);
        }
        None => {
            println!("{label:<58}    not measured on this platform");
        }
    }
}

fn main() {
    bench::assert_release_build();

    let files: u64 = std::env::args()
        .nth(1)
        .and_then(|a| a.parse().ok())
        .unwrap_or(1_920_000);
    let mut spec = FixtureSpec::large(bench::BENCH_SEED);
    spec.files = files;
    spec.directories = (files / 24).clamp(10, 80_000) as u32;

    let rows = spec.total_rows();
    let samples = bench::sample_count();
    let scan_name = bench::scan_id_for(rows);
    let path = bench::fixture_path(rows);
    std::fs::create_dir_all(bench::bench_dir()).unwrap();

    let mut report = BenchReport::new(rows);
    println!(
        "fixture {rows} rows, seed {}, batch {}, {samples} samples/query",
        bench::BENCH_SEED,
        bench::BENCH_BATCH_SIZE
    );

    // ---- 1. build (or reuse) -------------------------------------------------
    if path.exists() {
        println!("reusing {}", path.display());
        println!("write throughput: not measured (fixture reused; delete it to re-measure)");
    } else {
        println!("generating {rows} rows into {}", path.display());
        let started = Instant::now();
        let db = ScanDb::create(
            &path,
            &NewScan {
                scan_id: ScanId::new(scan_name.clone()),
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
        let manifest = generate(
            &spec,
            &mut writer,
            bench::BENCH_BATCH_SIZE,
            &ScanControl::new(),
        )
        .unwrap();
        let write_secs = started.elapsed().as_secs_f64();

        let fin = Instant::now();
        writer.finalize(ScanState::CompletedWithErrors, 1).unwrap();
        let finalize_secs = fin.elapsed().as_secs_f64();

        // One `sink.records()` call per full batch, plus the trailing partial.
        let batches = rows.div_ceil(bench::BENCH_BATCH_SIZE as u64);
        println!(
            "wrote {rows} rows in {write_secs:.1}s; finalize (indexes + rollups + ANALYZE) \
             {finalize_secs:.1}s; errors {}",
            manifest.error_count
        );
        report.push_single(
            "db write throughput",
            "rows/s",
            rows as f64 / write_secs,
            Some("single build; n=1, no percentile"),
        );
        report.push_single(
            "db batch throughput",
            "batches/s",
            batches as f64 / write_secs,
            Some("batches = ceil(rows / batch_size)"),
        );
        report.push_single("db write wall clock", "s", write_secs, None);
        report.push_single(
            "finalize (indexes + rollups + ANALYZE)",
            "s",
            finalize_secs,
            None,
        );
    }

    let size_mib = std::fs::metadata(&path).unwrap().len() as f64 / 1_048_576.0;
    println!("db size {size_mib:.0} MiB");
    report.push_single("db file size", "MiB", size_mib, None);
    record_rss(&mut report, "rss after fixture build/open");

    // ---- 2. queries ----------------------------------------------------------
    let service = SqliteQueryService::new(FileLocator(path.clone()));
    let scan = ScanId::new(scan_name.clone());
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

    println!("\nqueries (p50/p95 over {samples} runs, one warmup excluded)");
    let r = &mut report;

    bench_query(r, samples, "children of root (size desc, 100)", &|| {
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
    bench_query(r, samples, "children of subdir (name asc, page 3)", &|| {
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
    bench_query(r, samples, "scope summary (root)", &|| {
        service.scope_summary(&scan, None).unwrap();
    });
    bench_query(r, samples, "scope summary (subdir)", &|| {
        service.scope_summary(&scan, Some(first_child)).unwrap();
    });
    bench_query(r, samples, "top 100 files (root)", &|| {
        service.largest_files(&scan, None, 100).unwrap();
    });
    bench_query(r, samples, "top 100 files (subdir)", &|| {
        service
            .largest_files(&scan, Some(first_child), 100)
            .unwrap();
    });
    bench_query(r, samples, "extension breakdown (root)", &|| {
        service.extension_breakdown(&scan, None, 50).unwrap();
    });
    bench_query(r, samples, "extension breakdown (subdir)", &|| {
        service
            .extension_breakdown(&scan, Some(first_child), 50)
            .unwrap();
    });
    bench_query(r, samples, "age buckets (root)", &|| {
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
    bench_query(r, samples, "owner stale ranking (root)", &|| {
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
    bench_query(
        r,
        samples,
        "search ext=pdf,size>1MiB sort size (page 1)",
        &|| {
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
        },
    );
    bench_query(r, samples, "search same + totals", &|| {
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
    bench_query(
        r,
        samples,
        "search owner + modified<1y sort modified",
        &|| {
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
        },
    );
    bench_query(
        r,
        samples,
        "search name contains 'report' (page 1)",
        &|| {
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
        },
    );
    bench_query(r, samples, "scan errors page", &|| {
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

    record_rss(&mut report, "rss after query set");

    // ---- 3. owner enrichment -------------------------------------------------
    // Runs *after* the query set so the query numbers describe the untouched,
    // freshly finalized database. `MockOwnerEnricher::passthrough` answers every
    // lookup with `Ok(None)`, so no row is rewritten — what this measures is the
    // enrichment engine's own cost: paging every node out of SQLite, fanning the
    // paths across workers and draining the results. The Win32
    // `GetNamedSecurityInfo` call a real scan makes is *not* included and is by
    // far the dominant term on Windows. This number is a floor, not a forecast.
    println!("\nowner enrichment (all {rows} nodes, mock enricher — no Win32 call)");
    let mut edb = ScanDb::open(&path).unwrap();
    let enricher = MockOwnerEnricher::passthrough();
    let resolver = MockSidResolver::new();
    let started = Instant::now();
    let outcome = enrich_owners(
        &mut edb,
        &enricher,
        &resolver,
        OwnerEnrichmentConfig::default(),
        &CancellationToken::new(),
        &mut |_p| {},
        || 0,
    )
    .unwrap();
    let enrich_secs = started.elapsed().as_secs_f64();
    let nodes_per_sec = outcome.nodes_visited as f64 / enrich_secs;
    println!(
        "visited {} nodes in {enrich_secs:.1}s = {nodes_per_sec:.0} nodes/s ({} unique sids)",
        outcome.nodes_visited, outcome.unique_sids
    );
    report.push_single(
        "owner enrichment (mock enricher)",
        "nodes/s",
        nodes_per_sec,
        Some("engine overhead only; excludes the Win32 GetNamedSecurityInfo call"),
    );
    drop(edb);

    // ---- 4. duplicate hashing throughput ------------------------------------
    // SYNTHETIC AND SINGLE-FILE. The duplicate engine reads real files, so a
    // 2M-file end-to-end run is not possible here. This hashes one generated
    // file and reports the rate. It says nothing about per-file open/stat
    // overhead, nothing about the engine's worker scheduling, and nothing about
    // network shares — a real duplicate run over many small files is dominated
    // by exactly those terms, not by hash speed.
    println!("\nduplicate hashing (SYNTHETIC single-file throughput, not an end-to-end run)");
    hash_throughput(&mut report, samples);

    // ---- 5. query plans ------------------------------------------------------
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
        ("search name contains 'report' (trigram index + LIKE re-check)", "SELECT n.id FROM nodes n WHERE n.object_type <> 1 AND n.id IN (SELECT rowid FROM nodes_fts WHERE nodes_fts MATCH 'name:\"rep\" AND name:\"epo\" AND name:\"por\" AND name:\"ort\"') AND n.name LIKE '%report%' ESCAPE '!' ORDER BY n.logical_size DESC LIMIT 250"),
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

    // ---- 6. report -----------------------------------------------------------
    report.print_table();
    match report.write_json_if_requested() {
        Some(p) => println!("\nJSON report written to {}", p.display()),
        None => println!("\nset OMNISPACE_BENCH_JSON=<path> to write a machine-readable report"),
    }
}

/// Hash one generated file and report fingerprint / content-hash throughput.
///
/// The file is written into the bench directory and removed afterwards. After
/// the first pass it lives in the OS page cache, so these are **CPU** hashing
/// rates, not disk rates — deliberately, because that is the term the duplicate
/// engine's worker count is sized against. Disk is measured by nothing here.
fn hash_throughput(report: &mut BenchReport, samples: usize) {
    let path = bench::bench_dir().join("hash-throughput.bin");
    if let Err(e) = write_random_file(&path, HASH_FILE_BYTES) {
        println!(
            "could not create {}: {e} — hashing not measured",
            path.display()
        );
        return;
    }
    let size = match std::fs::metadata(&path) {
        Ok(m) => m.len(),
        Err(e) => {
            println!(
                "could not stat {}: {e} — hashing not measured",
                path.display()
            );
            let _ = std::fs::remove_file(&path);
            return;
        }
    };
    let expected = Expected {
        size,
        modified_at: None,
    };
    let cancel = CancellationToken::new();
    let mut buf = vec![0u8; READ_BUFFER];
    let mib = size as f64 / 1_048_576.0;

    // Content hash: reads every byte. Fewer samples — each pass is the whole file.
    let content_samples = samples.clamp(1, 10);
    let mut content = Samples::new();
    let mut ok = true;
    for _ in 0..content_samples {
        let t = Instant::now();
        match hash::content_hash(&path, expected, &mut buf, &cancel) {
            Ok(Ok(outcome)) if outcome.bytes_read == size => {
                content.record_value(mib / t.elapsed().as_secs_f64());
            }
            other => {
                println!("content_hash did not complete cleanly: {other:?} — not measured");
                ok = false;
                break;
            }
        }
    }
    if ok && !content.is_empty() {
        println!(
            "content hash (sha256, {mib:.0} MiB)   p50 {:>8.0} MiB/s   p95 {:>8.0} MiB/s",
            content.p50(),
            content.p95()
        );
        report.push_noted(
            "duplicate content hash (sha256)",
            "MiB/s",
            &content,
            Some("SYNTHETIC: one page-cached file; not an end-to-end duplicate run"),
        );
    }

    // Fingerprint: head+tail window only, so throughput is quoted as the
    // apparent rate over the file's logical size — it reads ~128 KiB, not 256 MiB.
    let mut fp = Samples::new();
    let mut fp_bytes = 0u64;
    for _ in 0..samples {
        let t = Instant::now();
        match hash::fingerprint(&path, expected, FINGERPRINT_BLOCK, &mut buf, &cancel) {
            Ok(Ok(outcome)) => {
                fp_bytes = outcome.bytes_read;
                fp.record(t.elapsed());
            }
            other => {
                println!("fingerprint did not complete cleanly: {other:?} — not measured");
                fp = Samples::new();
                break;
            }
        }
    }
    if !fp.is_empty() {
        println!(
            "fingerprint ({} KiB sampled of {mib:.0} MiB)   p50 {:>8.3} ms   p95 {:>8.3} ms",
            fp_bytes / 1024,
            fp.p50(),
            fp.p95()
        );
        report.push_noted(
            "duplicate fingerprint (head+tail sha256)",
            "ms/file",
            &fp,
            Some("SYNTHETIC: one page-cached file; reads a head+tail window, not the whole file"),
        );
    }

    let _ = std::fs::remove_file(&path);
}

/// Write `bytes` of pseudo-random data using the fixture generator's own RNG,
/// so the file is reproducible and incompressible.
fn write_random_file(path: &Path, bytes: u64) -> std::io::Result<()> {
    let mut rng = Rng::new(bench::BENCH_SEED);
    let mut file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut chunk = vec![0u8; 1024 * 1024];
    let mut written = 0u64;
    while written < bytes {
        for word in chunk.chunks_mut(8) {
            let v = rng.next_u64().to_le_bytes();
            let n = word.len();
            word.copy_from_slice(&v[..n]);
        }
        let take = ((bytes - written) as usize).min(chunk.len());
        file.write_all(&chunk[..take])?;
        written += take as u64;
    }
    file.flush()
}
