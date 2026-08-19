//! Start-up recovery must only ever touch scans this process does not own
//! (PRD §12, ARCHITECTURE.md §7).
//!
//! Recovery labels non-terminal catalog rows `failed` and calls `finalize` on
//! their databases. Doing that to a *live* scan corrupts it: `finalize` builds
//! the rollups and flips `scan_metadata.state` to a terminal value, so the
//! still-growing scan starts reporting itself as complete with partial
//! aggregates, and the two writers contend for the same file.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashSet;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use omnispace_lib::db::{AppDirs, CatalogDb, CatalogScan, NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    ScanControl, ScanId, ScanOptions, ScanPhase, ScanProfile, ScanSource, ScanState, ScanTarget,
    TargetKind,
};
use omnispace_lib::fixtures::{generate, FixtureSpec};
use omnispace_lib::scan::{recover_incomplete_scans, MockScanner, Scanner, StartScan};
use omnispace_lib::AppState;

/// Enough attempts to make the (previously ~10 %) interleaving overwhelmingly
/// likely if the catalog interlock regresses.
const ATTEMPTS: u64 = 40;

fn target(display_path: &str) -> ScanTarget {
    ScanTarget {
        internal_path: format!("\\\\?\\{display_path}"),
        display_path: display_path.into(),
        target_kind: TargetKind::LocalFolder,
        scan_profile: ScanProfile::Standard,
    }
}

#[test]
fn recovery_never_adopts_a_scan_that_is_starting_at_the_same_moment() {
    for attempt in 0..ATTEMPTS {
        let tmp = tempfile::tempdir().unwrap();
        let state = Arc::new(AppState::new(tmp.path().join("OmniSpace")).unwrap());

        // Exactly the start-up situation: recovery runs on its own thread while
        // the user starts a scan from the UI.
        let recovery = {
            let state = Arc::clone(&state);
            thread::spawn(move || state.recover_incomplete_scans().unwrap())
        };
        let started = {
            let state = Arc::clone(&state);
            thread::spawn(move || {
                let scanner: Arc<dyn Scanner> = Arc::new(
                    MockScanner::generated(FixtureSpec {
                        files: 400,
                        ..FixtureSpec::tiny(attempt)
                    })
                    .with_batch_delay(Duration::from_millis(1)),
                );
                state
                    .scans
                    .start_scan(StartScan {
                        target: target("D:\\Data"),
                        options: ScanOptions::default(),
                        display_name: "live".into(),
                        scanner,
                    })
                    .unwrap()
            })
        };

        let recovered = recovery.join().unwrap();
        let scan_id = started.join().unwrap().scan_id;
        assert!(
            !recovered.iter().any(|r| r.scan_id == scan_id),
            "attempt {attempt}: recovery adopted the live scan {scan_id} and finalized \
             the database its own writer was still committing to"
        );

        let state_after = state
            .scans
            .wait(&scan_id, Duration::from_secs(60))
            .expect("the scan finished");
        assert!(
            state_after.is_terminal(),
            "attempt {attempt}: {state_after:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// Labelling gaps (Phase 15, TEST_STRATEGY.md §5 "application restart with
// incomplete scans")
//
// `scan_pipeline.rs::restart_recovery_labels_incomplete_databases` covers the
// five headline fixtures — running, orphan, missing database, completed, live.
// These cover what it does not: the two other non-terminal states a crash can
// leave behind, the imported-scan guard, a pass-3 finalize that itself fails,
// and running the whole thing twice.
// ---------------------------------------------------------------------------

fn storage() -> (tempfile::TempDir, AppDirs, CatalogDb) {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
    dirs.ensure().unwrap();
    let catalog = CatalogDb::open(dirs.catalog_db()).unwrap();
    (tmp, dirs, catalog)
}

fn new_scan(scan_id: &ScanId, spec: &FixtureSpec) -> NewScan {
    NewScan {
        scan_id: scan_id.clone(),
        root_display_path: spec.root_display_path.clone(),
        root_internal_path: format!("\\\\?\\{}", spec.root_display_path),
        target_kind: TargetKind::LocalFolder,
        profile: ScanProfile::Standard,
        started_at: 1_000,
        filesystem_type: Some("NTFS".into()),
        volume_identity: None,
    }
}

/// A partial database whose writer was dropped without finalizing — what a
/// crash or a forced exit leaves behind.
fn write_interrupted_db(dirs: &AppDirs, scan_id: &ScanId, spec: &FixtureSpec) {
    let db = ScanDb::create(dirs.scan_db(scan_id).unwrap(), &new_scan(scan_id, spec)).unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    generate(spec, &mut writer, 100, &ScanControl::new()).unwrap();
    drop(writer);
}

fn active_row(scan_id: &ScanId, started_at: i64, state: ScanState) -> CatalogScan {
    CatalogScan {
        scan_id: scan_id.clone(),
        display_name: format!("scan {scan_id}"),
        display_path: "D:\\Data".into(),
        target_kind: TargetKind::LocalFolder,
        profile: ScanProfile::Standard,
        source: ScanSource::Local,
        state,
        started_at,
        completed_at: None,
        file_count: 0,
        folder_count: 0,
        logical_bytes: 0,
        allocated_bytes: None,
        error_count: 0,
        db_file: format!("scans/{}.db", scan_id.as_str()),
        phase: Some(ScanPhase::Enumerating),
        heartbeat_at: Some(started_at),
        paused_ms: 0,
        failure: None,
        stale_at: None,
    }
}

fn metadata_state(dirs: &AppDirs, scan_id: &ScanId) -> ScanState {
    ScanDb::open_read_only(dirs.scan_db(scan_id).unwrap())
        .unwrap()
        .metadata()
        .unwrap()
        .state
}

/// A scan paused at a job boundary, or one that had been asked to cancel, is
/// exactly as interrupted as a running one: the process died before either
/// reached a terminal state. Recovery keys on `is_terminal`, and this is the
/// test that fails if someone narrows it to `state == Running`.
#[test]
fn paused_and_cancelling_scans_are_recovered_like_running_ones() {
    let (_tmp, dirs, catalog) = storage();
    let spec = FixtureSpec::tiny(101);

    let paused = ScanId::new("scan-paused");
    let cancelling = ScanId::new("scan-cancelling");
    let queued = ScanId::new("scan-queued");
    for (id, state) in [
        (&paused, ScanState::Paused),
        (&cancelling, ScanState::Cancelling),
        (&queued, ScanState::Queued),
    ] {
        write_interrupted_db(&dirs, id, &spec);
        catalog.upsert_scan(&active_row(id, 400, state)).unwrap();
    }

    let recovered = recover_incomplete_scans(&dirs, &catalog, &HashSet::new(), 9_000).unwrap();
    assert_eq!(recovered.len(), 3, "{recovered:?}");

    for (id, previous) in [
        (&paused, ScanState::Paused),
        (&cancelling, ScanState::Cancelling),
        (&queued, ScanState::Queued),
    ] {
        let entry = recovered.iter().find(|r| &r.scan_id == id).unwrap();
        assert_eq!(
            entry.previous_state, previous,
            "{id} must report what it was interrupted from"
        );
        assert_eq!(entry.state, ScanState::Failed, "{id}");
        assert_eq!(
            entry.failure.as_ref().map(|f| f.code.as_str()),
            Some("SCAN_INTERRUPTED"),
            "{id}"
        );
        assert!(!entry.orphan && !entry.db_missing, "{id}");

        let row = catalog.get_scan(id).unwrap().expect("catalog row");
        assert_eq!(row.state, ScanState::Failed, "{id}");
        assert!(row.completed_at.is_some(), "{id}");
        assert!(
            row.file_count > 0,
            "{id}: the counters are read back from the finalized database"
        );
        assert_eq!(
            metadata_state(&dirs, id),
            ScanState::Failed,
            "{id}: the database itself was finalized so the partial scan stays queryable"
        );
    }
}

/// An imported scan is an offline snapshot (PRD FR-1000): no process ever owned
/// it, so there is nothing to recover, and finalizing it would rewrite
/// somebody else's data. The guard only bites for a non-terminal row — a
/// terminal one is skipped by `is_terminal` regardless — so the fixture has to
/// be an imported row that still looks active.
#[test]
fn imported_scans_are_never_touched_by_recovery() {
    let (_tmp, dirs, catalog) = storage();
    let spec = FixtureSpec::tiny(102);

    let imported = ScanId::new("scan-imported");
    write_interrupted_db(&dirs, &imported, &spec);
    let mut row = active_row(&imported, 500, ScanState::Running);
    row.source = ScanSource::Imported;
    catalog.upsert_scan(&row).unwrap();

    // A local one alongside it, so a recovery that silently did nothing at all
    // could not pass this test.
    let local = ScanId::new("scan-local");
    write_interrupted_db(&dirs, &local, &spec);
    catalog
        .upsert_scan(&active_row(&local, 500, ScanState::Running))
        .unwrap();

    let recovered = recover_incomplete_scans(&dirs, &catalog, &HashSet::new(), 9_000).unwrap();
    assert_eq!(
        recovered
            .iter()
            .map(|r| r.scan_id.clone())
            .collect::<Vec<_>>(),
        vec![local.clone()],
        "only the local scan is recoverable"
    );

    let after = catalog.get_scan(&imported).unwrap().expect("catalog row");
    assert_eq!(after.state, ScanState::Running, "the row is left alone");
    assert!(after.failure.is_none());
    assert!(after.completed_at.is_none());
    assert_eq!(
        metadata_state(&dirs, &imported),
        ScanState::Running,
        "recovery must not finalize an imported database"
    );
    assert_eq!(metadata_state(&dirs, &local), ScanState::Failed);
}

/// Pass 3 rebuilds the rollups so a partial scan stays queryable. When that
/// itself fails the row must say so: a `SCAN_INTERRUPTED` with no further
/// detail would send the user to a scan that opens but reports nothing, with
/// nothing anywhere explaining why.
#[test]
fn a_failed_recovery_finalize_is_surfaced_with_its_detail() {
    let (_tmp, dirs, catalog) = storage();
    let spec = FixtureSpec::tiny(103);

    let broken = ScanId::new("scan-broken");
    write_interrupted_db(&dirs, &broken, &spec);
    catalog
        .upsert_scan(&active_row(&broken, 600, ScanState::Running))
        .unwrap();
    // The file is still there (so pass 1 does not call it missing) but SQLite
    // cannot open it, which is what a torn write or a truncated file looks
    // like. Corruption in the bytes, not in the permissions: this has to work
    // the same on every platform (ADR-011).
    std::fs::write(dirs.scan_db(&broken).unwrap(), b"this is not a database").unwrap();

    let recovered = recover_incomplete_scans(&dirs, &catalog, &HashSet::new(), 9_000).unwrap();
    let entry = recovered.iter().find(|r| r.scan_id == broken).unwrap();
    assert!(
        !entry.db_missing,
        "the file exists; calling it missing would be a different, wrong remedy"
    );
    let failure = entry.failure.as_ref().expect("a recorded failure");
    assert_eq!(failure.code, "SCAN_INTERRUPTED");
    let details = failure.details.clone().unwrap_or_default();
    assert!(
        details.contains("recovery finalize failed"),
        "the finalize failure must not be swallowed: {details:?}"
    );

    let row = catalog.get_scan(&broken).unwrap().expect("catalog row");
    assert_eq!(row.state, ScanState::Failed);
    assert!(row
        .failure
        .and_then(|f| f.details)
        .unwrap_or_default()
        .contains("recovery finalize failed"));
}

/// Recovery runs on every start-up, including the one right after a run that
/// already recovered everything. The second pass must find nothing and change
/// nothing — an orphan adopted once must not be re-adopted, and a row already
/// labelled `Failed` must not have its timestamps or counters rewritten.
#[test]
fn a_second_restart_finds_nothing_left_to_recover() {
    let (_tmp, dirs, catalog) = storage();
    let spec = FixtureSpec::tiny(104);

    let interrupted = ScanId::new("scan-interrupted");
    write_interrupted_db(&dirs, &interrupted, &spec);
    catalog
        .upsert_scan(&active_row(&interrupted, 700, ScanState::Running))
        .unwrap();

    // No catalog row: pass 2 adopts it. Adoption is the step most likely to
    // repeat itself.
    let orphan = ScanId::new("scan-orphan");
    write_interrupted_db(&dirs, &orphan, &spec);

    let first = recover_incomplete_scans(&dirs, &catalog, &HashSet::new(), 9_000).unwrap();
    assert_eq!(first.len(), 2, "{first:?}");
    let after_first = catalog.list_scans().unwrap();

    // A different clock, so a row that got rewritten would show it.
    let second = recover_incomplete_scans(&dirs, &catalog, &HashSet::new(), 99_000).unwrap();
    assert!(
        second.is_empty(),
        "the second restart re-recovered {second:?}"
    );
    assert_eq!(
        catalog.list_scans().unwrap(),
        after_first,
        "no catalog row may be touched by an idempotent second pass"
    );
    for id in [&interrupted, &orphan] {
        assert_eq!(metadata_state(&dirs, id), ScanState::Failed, "{id}");
        assert!(
            dirs.scan_db(id).unwrap().exists(),
            "{id}: recovery adopts orphan databases, it never deletes them"
        );
    }
}
