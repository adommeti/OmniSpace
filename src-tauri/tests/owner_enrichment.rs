//! Owner enrichment (Phase 06): the engine over a real scan database, the
//! query service's owner-name join and hard-link accounting, and the
//! orchestrator's `Enriching` phase end to end (PRD FR-400, AT-06).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tempfile::TempDir;

use omnispace_lib::db::{AppDirs, CatalogDb, NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    CancellationToken, EnrichmentState, FileRecord, NodeId, ObjectType, ScanId, ScanOptions,
    ScanPhase, ScanProfile, ScanState, ScanTarget, TargetKind,
};
use omnispace_lib::enrichment::{
    enrich_owners, MockOwnerEnricher, MockSidResolver, OwnerEnrichmentConfig, OwnerProgress,
    PHASE_OWNER,
};
use omnispace_lib::fixtures::FixtureSpec;
use omnispace_lib::query::{
    OwnerBreakdownRequest, QueryService, ScanDbLocator, SqliteQueryService,
};
use omnispace_lib::scan::{
    CollectingEvents, MockScanner, ScanEventKind, ScanManager, ScanResourceConfig, Scanner,
    StartScan,
};
use omnispace_lib::AppResult;

const ROOT: &str = "D:\\Data";
const SID_A: &str = "S-1-5-21-1-1-1-1001";
const SID_B: &str = "S-1-5-21-9-9-9-500";
const WAIT: Duration = Duration::from_secs(60);

struct DirLocator(PathBuf);

impl ScanDbLocator for DirLocator {
    fn locate(&self, scan_id: &ScanId) -> AppResult<PathBuf> {
        Ok(self.0.join(format!("{}.db", scan_id.as_str())))
    }
}

fn record(id: i64, name: &str, size: u64) -> FileRecord {
    FileRecord {
        node_id: NodeId(id),
        parent_id: (id != 1).then_some(NodeId(1)),
        depth: u32::from(id != 1),
        name: name.into(),
        display_path: if id == 1 {
            ROOT.into()
        } else {
            format!("{ROOT}\\{name}")
        },
        object_type: if id == 1 {
            ObjectType::Directory
        } else {
            ObjectType::File
        },
        logical_size: size,
        allocated_size: Some(size.div_ceil(4_096) * 4_096),
        created_at: None,
        modified_at: Some(1_000),
        attributes: None,
        reparse_tag: None,
        owner_sid: None,
        file_identity: None,
        hard_link_count: None,
    }
}

/// Root + `files` files, finalized as Completed. Returns the DB path.
fn build_scan(dir: &Path, id: &str, records: Vec<FileRecord>) -> PathBuf {
    let path = dir.join(format!("{id}.db"));
    let db = ScanDb::create(
        &path,
        &NewScan {
            scan_id: ScanId::new(id),
            root_display_path: ROOT.into(),
            root_internal_path: format!("\\\\?\\{ROOT}"),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Admin,
            started_at: 1,
            filesystem_type: Some("NTFS".into()),
            volume_identity: None,
        },
    )
    .unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    writer.write_records(&records).unwrap();
    writer.finalize(ScanState::Completed, 2).unwrap();
    path
}

fn count(db: &ScanDb, sql: &str) -> i64 {
    db.connection().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn engine_sets_owners_keeps_unresolved_sids_and_resolves_each_sid_once() {
    let tmp = tempfile::tempdir().unwrap();
    let mut records = vec![record(1, "root", 0)];
    for i in 2..=41 {
        records.push(record(i, &format!("f{i}.bin"), 100 * i as u64));
    }
    let path = build_scan(tmp.path(), "owners", records);

    let enricher = MockOwnerEnricher::with_fallback(SID_A)
        .owner(&format!("{ROOT}\\f5.bin"), SID_B)
        .owner(&format!("{ROOT}\\f6.bin"), SID_B)
        .fail(&format!("{ROOT}\\f7.bin"), 5);
    let resolver = MockSidResolver::new()
        .resolved(SID_A, "CORP\\alice")
        .unresolved(SID_B);

    let mut db = ScanDb::open(&path).unwrap();
    let mut progress: Vec<OwnerProgress> = Vec::new();
    let outcome = enrich_owners(
        &mut db,
        &enricher,
        &resolver,
        OwnerEnrichmentConfig {
            workers: 3,
            page_size: 100,
            chunk_size: 4,
        },
        &CancellationToken::new(),
        &mut |p| progress.push(*p),
        || 42,
    )
    .unwrap();

    assert_eq!(outcome.state, EnrichmentState::Complete);
    assert_eq!(outcome.nodes_visited, 41);
    assert_eq!(outcome.owners_set, 40, "root + 39 files, minus the failure");
    assert_eq!(outcome.errors, 1);
    assert_eq!(outcome.unique_sids, 2);
    assert_eq!(outcome.resolved_sids, 1);
    assert_eq!(enricher.calls.load(Ordering::Relaxed), 41);
    assert_eq!(
        resolver.calls.load(Ordering::Relaxed),
        2,
        "one resolution per distinct SID, not per file"
    );
    assert_eq!(progress.last().map(|p| p.nodes_done), Some(41));
    assert!(progress.iter().all(|p| p.nodes_total == 41));

    // Rows: SIDs by id, the failed one untouched, the error preserved.
    assert_eq!(
        count(
            &db,
            &format!("SELECT COUNT(*) FROM nodes WHERE owner_sid = '{SID_A}'")
        ),
        38
    );
    assert_eq!(
        count(
            &db,
            &format!("SELECT COUNT(*) FROM nodes WHERE owner_sid = '{SID_B}'")
        ),
        2
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM nodes WHERE id = 7 AND owner_sid IS NULL"
        ),
        1
    );
    let (node_id, phase, os_code): (Option<i64>, String, Option<i64>) = db
        .connection()
        .query_row("SELECT node_id, phase, os_code FROM scan_errors", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .unwrap();
    assert_eq!(
        (node_id, phase.as_str(), os_code),
        (Some(7), PHASE_OWNER, Some(5))
    );

    // Cache table: resolved name for A, an explicit NULL row for B.
    let names: Vec<(String, Option<String>, i64)> = db
        .connection()
        .prepare("SELECT sid, account, resolved_at FROM owner_names ORDER BY sid")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        names,
        vec![
            (SID_A.into(), Some("CORP\\alice".into()), 42),
            (SID_B.into(), None, 42),
        ]
    );

    let meta = db.metadata().unwrap();
    assert_eq!(meta.owner_state, EnrichmentState::Complete);
    assert_eq!(meta.error_count, 1);
    // The owner index was rebuilt after the bulk update.
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = 'idx_nodes_owner'"
        ),
        1
    );

    // Query service: owner breakdown carries names, keeps the unresolved SID.
    drop(db);
    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));
    let owners = service
        .owner_breakdown(
            &ScanId::new("owners"),
            &OwnerBreakdownRequest {
                scope: None,
                stale_after_days: 30,
                now: 10_000_000_000,
                limit: 10,
            },
        )
        .unwrap();
    let a = owners
        .items
        .iter()
        .find(|o| o.owner_sid.as_deref() == Some(SID_A))
        .unwrap();
    assert_eq!(a.owner_name.as_deref(), Some("CORP\\alice"));
    assert_eq!(a.file_count, 37, "38 rows minus the root directory");
    let b = owners
        .items
        .iter()
        .find(|o| o.owner_sid.as_deref() == Some(SID_B))
        .unwrap();
    assert_eq!(b.owner_name, None, "unresolved SID stays visible");
    assert_eq!(b.file_count, 2);
    let none = owners.items.iter().find(|o| o.owner_sid.is_none()).unwrap();
    assert_eq!(none.file_count, 1, "the file whose lookup failed");
}

#[test]
fn engine_cancellation_leaves_a_truthful_partial_marker() {
    let tmp = tempfile::tempdir().unwrap();
    let mut records = vec![record(1, "root", 0)];
    for i in 2..=10 {
        records.push(record(i, &format!("f{i}.bin"), 10));
    }
    let path = build_scan(tmp.path(), "cancel", records);
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let mut db = ScanDb::open(&path).unwrap();
    let outcome = enrich_owners(
        &mut db,
        &MockOwnerEnricher::with_fallback(SID_A),
        &MockSidResolver::new(),
        OwnerEnrichmentConfig::default(),
        &cancellation,
        &mut |_| {},
        || 1,
    )
    .unwrap();
    assert_eq!(outcome.state, EnrichmentState::Partial);
    assert_eq!(outcome.nodes_visited, 0);
    assert_eq!(db.metadata().unwrap().owner_state, EnrichmentState::Partial);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM nodes WHERE owner_sid IS NOT NULL"
        ),
        0
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM owner_names"), 0);
}

#[test]
fn passthrough_enricher_keeps_scanner_owners_and_still_resolves_them() {
    let tmp = tempfile::tempdir().unwrap();
    let mut records = vec![record(1, "root", 0)];
    for i in 2..=6 {
        let mut r = record(i, &format!("f{i}.bin"), 10);
        r.owner_sid = Some(if i % 2 == 0 {
            SID_A.into()
        } else {
            "S-1-5-18".into()
        });
        records.push(r);
    }
    let path = build_scan(tmp.path(), "pass", records);
    let mut db = ScanDb::open(&path).unwrap();
    let outcome = enrich_owners(
        &mut db,
        &MockOwnerEnricher::passthrough(),
        &MockSidResolver::new(),
        OwnerEnrichmentConfig::default(),
        &CancellationToken::new(),
        &mut |_| {},
        || 1,
    )
    .unwrap();
    assert_eq!(outcome.owners_set, 0);
    assert_eq!(outcome.unique_sids, 2);
    assert_eq!(outcome.resolved_sids, 2);
    let system: Option<String> = db
        .connection()
        .query_row(
            "SELECT account FROM owner_names WHERE sid = 'S-1-5-18'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(system.as_deref(), Some("NT AUTHORITY\\SYSTEM"));
}

#[test]
fn scope_summary_separates_entry_and_physical_hard_link_views() {
    let tmp = tempfile::tempdir().unwrap();
    let ident = vec![3u8; 24];
    let mut a = record(2, "a.bin", 4_000);
    let mut b = record(3, "b.bin", 4_000);
    for r in [&mut a, &mut b] {
        r.file_identity = Some(ident.clone());
        r.hard_link_count = Some(2);
    }
    let mut solo = record(4, "solo.bin", 100);
    solo.hard_link_count = Some(1);
    build_scan(tmp.path(), "links", vec![record(1, "root", 0), a, b, solo]);
    let service = SqliteQueryService::new(DirLocator(tmp.path().to_path_buf()));
    let summary = service.scope_summary(&ScanId::new("links"), None).unwrap();
    assert_eq!(summary.file_count, 3);
    assert_eq!(summary.logical_bytes, 8_100, "entry view counts both names");
    assert_eq!(summary.hard_links.link_entries, 2);
    assert_eq!(summary.hard_links.extra_entries, 1);
    assert_eq!(summary.hard_links.extra_logical_bytes, 4_000);
    assert_eq!(summary.hard_links.extra_allocated_bytes, 4_096);
    assert!(summary.hard_links.physical_is_exact());
    assert_eq!(
        summary.logical_bytes - summary.hard_links.extra_logical_bytes,
        4_100,
        "physical interpretation"
    );
    // The same figures for the root as a scope node.
    let by_node = service
        .scope_summary(&ScanId::new("links"), Some(NodeId(1)))
        .unwrap();
    assert_eq!(by_node.hard_links, summary.hard_links);
}

// ---------------------------------------------------------------------------
// Orchestrator: Enriching phase
// ---------------------------------------------------------------------------

fn manager_with(
    enricher: Arc<MockOwnerEnricher>,
    resolver: Arc<MockSidResolver>,
) -> (TempDir, Arc<ScanManager>, AppDirs, Arc<CollectingEvents>) {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
    dirs.ensure().unwrap();
    let catalog = Arc::new(Mutex::new(CatalogDb::open(dirs.catalog_db()).unwrap()));
    let events = Arc::new(CollectingEvents::default());
    let config = ScanResourceConfig {
        max_concurrent_scans: 2,
        global_worker_budget: 4,
        max_workers_per_scan: 2,
        batch_size: 500,
        queue_capacity_batches: 2,
        progress_interval_ms: 50,
        ..ScanResourceConfig::default()
    };
    let manager = Arc::new(
        ScanManager::new(config, dirs.clone(), catalog, events.clone())
            .with_owner_enrichment(enricher, resolver),
    );
    (tmp, manager, dirs, events)
}

fn target() -> ScanTarget {
    ScanTarget {
        display_path: ROOT.into(),
        internal_path: format!("\\\\?\\{ROOT}"),
        target_kind: TargetKind::LocalFolder,
        scan_profile: ScanProfile::Admin,
    }
}

#[test]
fn admin_profile_scan_runs_the_enriching_phase_after_enumeration() {
    let enricher = Arc::new(MockOwnerEnricher::with_fallback(SID_A));
    let resolver = Arc::new(MockSidResolver::new());
    let (_tmp, manager, dirs, events) = manager_with(Arc::clone(&enricher), Arc::clone(&resolver));
    let mut spec = FixtureSpec::tiny(11);
    spec.owners.clear(); // scanner stores no owners; enrichment must supply them
    spec.denied_directories = 0;
    spec.detached_errors = 0;
    let scanner: Arc<dyn Scanner> = Arc::new(MockScanner::generated(spec));

    let admin = ScanOptions {
        collect_owner: true,
        worker_budget: 2,
        ..ScanOptions::default()
    };
    let started = manager
        .start_scan(StartScan {
            target: target(),
            options: admin,
            display_name: "admin".into(),
            scanner: Arc::clone(&scanner),
        })
        .unwrap();
    let state = manager.wait(&started.scan_id, WAIT).unwrap();
    assert_eq!(state, ScanState::Completed);

    let db = ScanDb::open_read_only(dirs.scan_db(&started.scan_id).unwrap()).unwrap();
    let meta = db.metadata().unwrap();
    assert_eq!(meta.owner_state, EnrichmentState::Complete);
    let total = count(&db, "SELECT COUNT(*) FROM nodes");
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM nodes WHERE owner_sid IS NOT NULL"
        ),
        total
    );
    assert_eq!(count(&db, "SELECT COUNT(*) FROM owner_names"), 1);
    assert_eq!(enricher.calls.load(Ordering::Relaxed) as i64, total);
    assert_eq!(resolver.calls.load(Ordering::Relaxed), 1);
    let saw_enriching = events.for_scan(&started.scan_id).iter().any(|e| {
        e.kind == ScanEventKind::Progress
            && e.scan
                .progress
                .as_ref()
                .is_some_and(|p| p.phase == ScanPhase::Enriching && p.enriched_nodes > 0)
    });
    assert!(
        saw_enriching,
        "progress events must expose the Enriching phase"
    );

    // A Standard-profile scan (collect_owner = false) never calls the enricher.
    let before = enricher.calls.load(Ordering::Relaxed);
    let standard = manager
        .start_scan(StartScan {
            target: target(),
            options: ScanOptions::default(),
            display_name: "standard".into(),
            scanner,
        })
        .unwrap();
    assert_eq!(
        manager.wait(&standard.scan_id, WAIT).unwrap(),
        ScanState::Completed
    );
    assert_eq!(enricher.calls.load(Ordering::Relaxed), before);
    let db = ScanDb::open_read_only(dirs.scan_db(&standard.scan_id).unwrap()).unwrap();
    assert_eq!(
        db.metadata().unwrap().owner_state,
        EnrichmentState::NotCollected
    );
}

#[test]
fn owner_lookup_failures_make_the_scan_completed_with_errors() {
    let enricher = Arc::new(MockOwnerEnricher::with_fallback(SID_A).fail(ROOT, 5));
    let resolver = Arc::new(MockSidResolver::new());
    let (_tmp, manager, dirs, _events) = manager_with(enricher, resolver);
    let mut spec = FixtureSpec::tiny(12);
    spec.owners.clear();
    spec.denied_directories = 0;
    spec.detached_errors = 0;
    spec.root_display_path = ROOT.into();
    let scanner: Arc<dyn Scanner> = Arc::new(MockScanner::generated(spec));
    let started = manager
        .start_scan(StartScan {
            target: target(),
            options: ScanOptions {
                collect_owner: true,
                ..ScanOptions::default()
            },
            display_name: "admin".into(),
            scanner,
        })
        .unwrap();
    assert_eq!(
        manager.wait(&started.scan_id, WAIT).unwrap(),
        ScanState::CompletedWithErrors
    );
    let db = ScanDb::open_read_only(dirs.scan_db(&started.scan_id).unwrap()).unwrap();
    assert_eq!(
        count(
            &db,
            &format!("SELECT COUNT(*) FROM scan_errors WHERE phase = '{PHASE_OWNER}'")
        ),
        1
    );
    assert_eq!(db.metadata().unwrap().error_count, 1);
}

/// Issue #49: the SID→name cache behind the production resolver lives for the
/// whole process, so it must not grow with the number of distinct SIDs ever
/// seen. Evicting an entry cannot change a scan's results: a miss simply
/// repeats the deterministic `LookupAccountSidW` call for that SID.
#[test]
fn sid_name_cache_stays_bounded_past_its_capacity() {
    use omnispace_lib::enrichment::SidNameCache;

    let capacity = 8;
    let mut cache = SidNameCache::with_capacity(capacity);
    let over = 5;
    for i in 0..(capacity + over) {
        cache.insert(format!("S-1-5-21-{i}"), Some(format!("DOM\\user{i}")));
        assert!(cache.len() <= capacity, "cache grew past its bound at {i}");
    }
    assert_eq!(cache.len(), capacity);
    assert_eq!(cache.evictions(), over as u64);

    // Oldest entries went first; the newest are still served from cache.
    assert!(cache.get("S-1-5-21-0").is_none());
    assert_eq!(
        cache.get(&format!("S-1-5-21-{}", capacity + over - 1)),
        Some(&Some(format!("DOM\\user{}", capacity + over - 1)))
    );

    // Re-inserting a live key refreshes it instead of adding a second entry;
    // unresolved SIDs (ERROR_NONE_MAPPED is definitive) are cached too.
    cache.insert("S-1-5-21-12".to_string(), None);
    assert_eq!(cache.len(), capacity);
    assert_eq!(cache.get("S-1-5-21-12"), Some(&None));

    assert!(SidNameCache::default().capacity() >= 1024);
}
