//! Deterministic fixture wiring for the tool tests.
//!
//! The scan is generated once per test binary from `FixtureSpec::tiny`, which
//! is seeded and batch-size independent, so every question asked of it has the
//! same answer on every run and on every machine. `NOW_MS` is fixed for the
//! same reason: age and staleness answers that read the wall clock cannot be
//! asserted against a fixture (ADR-003 decision 5).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use tempfile::TempDir;

use crate::db::{CatalogDuplicateRun, NewScan, ScanDb, ScanWriter};
use crate::domain::{
    DuplicateProgress, DuplicateRunId, DuplicateRunState, ObjectType, ScanControl, ScanId,
    ScanProfile, ScanSource, ScanState, TargetKind,
};
use crate::duplicates::{DuplicateFileEntry, DuplicateGroupEntry, DuplicateRunSummary};
use crate::error::{AppError, AppResult};
use crate::fixtures::{generate, FixtureManifest, FixtureSpec};
use crate::query::{
    NodeFilter, NodeSortKey, Page, PageRequest, QueryService, ScanDbLocator, SearchRequest,
    SortDirection, SortSpec, SqliteQueryService,
};
use crate::scan::ScanSummary;

use super::{AiToolContext, DuplicateReadApi, ScanRegistry};

pub const SCAN_ID: &str = "fixture-scan";
pub const RUN_ID: &str = "fixture-run";
pub const ROOT: &str = "D:\\Data";
/// The fixture's own reference clock, a little after its newest file.
pub const NOW_MS: i64 = 1_760_000_000_000;

pub fn scan_id() -> ScanId {
    ScanId::new(SCAN_ID)
}

struct DirLocator(PathBuf);

impl ScanDbLocator for DirLocator {
    fn locate(&self, scan_id: &ScanId) -> AppResult<PathBuf> {
        Ok(self.0.join(format!("{}.db", scan_id.as_str())))
    }
}

struct Fixture {
    _tmp: TempDir,
    query: Arc<SqliteQueryService>,
    manifest: FixtureManifest,
}

fn fixture() -> &'static Fixture {
    static FIXTURE: OnceLock<Fixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let tmp = tempfile::tempdir().expect("tempdir");
        let spec = FixtureSpec::tiny(7);
        let db = ScanDb::create(
            tmp.path().join(format!("{SCAN_ID}.db")),
            &NewScan {
                scan_id: scan_id(),
                root_display_path: spec.root_display_path.clone(),
                root_internal_path: format!("\\\\?\\{}", spec.root_display_path),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Admin,
                started_at: 1_000,
                filesystem_type: Some("NTFS".into()),
                volume_identity: None,
            },
        )
        .expect("create scan db");
        let mut writer = ScanWriter::new(db).expect("writer");
        let manifest = generate(&spec, &mut writer, 97, &ScanControl::new()).expect("generate");
        writer
            .finalize(ScanState::CompletedWithErrors, 2_000)
            .expect("finalize");
        Fixture {
            query: Arc::new(SqliteQueryService::new(DirLocator(
                tmp.path().to_path_buf(),
            ))),
            _tmp: tmp,
            manifest,
        }
    })
}

fn summary(source: ScanSource) -> ScanSummary {
    let manifest = &fixture().manifest;
    ScanSummary {
        scan_id: scan_id(),
        display_name: "Data (D:)".into(),
        display_path: ROOT.into(),
        target_kind: TargetKind::LocalFolder,
        state: ScanState::CompletedWithErrors,
        source,
        profile: ScanProfile::Admin,
        started_at: crate::scan::time::iso8601_utc(1_000),
        completed_at: Some(crate::scan::time::iso8601_utc(2_000)),
        file_count: manifest.file_count,
        folder_count: manifest.folder_count,
        logical_bytes: manifest.logical_bytes,
        allocated_bytes: Some(manifest.allocated_bytes_known),
        error_count: manifest.error_count,
        progress: None,
        estimated_objects: None,
        pause_requested: false,
        failure: None,
        stale_at: None,
    }
}

struct StubScans(ScanSource);

impl ScanRegistry for StubScans {
    fn list_scans(&self) -> AppResult<Vec<ScanSummary>> {
        Ok(vec![summary(self.0)])
    }

    fn scan(&self, scan_id: &ScanId) -> AppResult<ScanSummary> {
        if scan_id.as_str() == SCAN_ID {
            Ok(summary(self.0))
        } else {
            Err(AppError::new(
                crate::error::ErrorCategory::Validation,
                "SCAN_NOT_FOUND",
                "No such scan",
            ))
        }
    }
}

/// No duplicate run has ever been started — the common case, and the one where
/// "no duplicates" would be a lie.
struct NoDuplicates;

fn no_run() -> AppError {
    AppError::new(
        crate::error::ErrorCategory::Validation,
        "DUPLICATE_RUN_NOT_FOUND",
        "No such duplicate run",
    )
}

impl DuplicateReadApi for NoDuplicates {
    fn list_runs(&self) -> AppResult<Vec<DuplicateRunSummary>> {
        Ok(vec![])
    }

    fn run_summary(&self, _run_id: &DuplicateRunId) -> AppResult<DuplicateRunSummary> {
        Err(no_run())
    }

    fn groups(
        &self,
        _run_id: &DuplicateRunId,
        _page: PageRequest,
    ) -> AppResult<Page<DuplicateGroupEntry>> {
        Err(no_run())
    }

    fn group_files(
        &self,
        _run_id: &DuplicateRunId,
        _group_id: i64,
        _page: PageRequest,
    ) -> AppResult<Page<DuplicateFileEntry>> {
        Err(no_run())
    }
}

/// One finished run: two groups, 300 recoverable bytes.
struct ScriptedDuplicates;

fn scripted_run() -> DuplicateRunSummary {
    DuplicateRunSummary::from_catalog(CatalogDuplicateRun {
        run_id: DuplicateRunId::new(RUN_ID),
        state: DuplicateRunState::Completed,
        started_at: 3_000,
        completed_at: Some(4_000),
        scope_summary: ROOT.into(),
        scope_count: 1,
        min_size_bytes: 1_024,
        verify_bytes: true,
        algorithm: "sha256".into(),
        progress: DuplicateProgress {
            candidate_files: 6,
            candidate_bytes: 900,
            hashed_files: 6,
            bytes_read: 900,
            failure_count: 0,
            group_count: 2,
            duplicate_files: 4,
            redundant_bytes: 300,
        },
        db_file: "duplicates/fixture-run.db".into(),
        failure: None,
    })
}

impl DuplicateReadApi for ScriptedDuplicates {
    fn list_runs(&self) -> AppResult<Vec<DuplicateRunSummary>> {
        Ok(vec![scripted_run()])
    }

    fn run_summary(&self, run_id: &DuplicateRunId) -> AppResult<DuplicateRunSummary> {
        if run_id.as_str() == RUN_ID {
            Ok(scripted_run())
        } else {
            Err(no_run())
        }
    }

    fn groups(
        &self,
        run_id: &DuplicateRunId,
        _page: PageRequest,
    ) -> AppResult<Page<DuplicateGroupEntry>> {
        if run_id.as_str() != RUN_ID {
            return Err(no_run());
        }
        Ok(Page {
            items: vec![
                DuplicateGroupEntry {
                    group_id: 1,
                    content_hash: "a".repeat(64),
                    size: 100,
                    member_count: 2,
                    total_bytes: 200,
                    redundant_bytes: 100,
                    verified: true,
                },
                DuplicateGroupEntry {
                    group_id: 2,
                    content_hash: "b".repeat(64),
                    size: 100,
                    member_count: 3,
                    total_bytes: 300,
                    redundant_bytes: 200,
                    verified: true,
                },
            ],
            offset: 0,
            total: Some(2),
            partial: false,
        })
    }

    fn group_files(
        &self,
        run_id: &DuplicateRunId,
        group_id: i64,
        _page: PageRequest,
    ) -> AppResult<Page<DuplicateFileEntry>> {
        if run_id.as_str() != RUN_ID {
            return Err(no_run());
        }
        let member = |name: &str| DuplicateFileEntry {
            group_id,
            scan_id: scan_id(),
            node_id: crate::domain::NodeId(1),
            display_path: format!("{ROOT}\\{name}"),
            size: 100,
            modified_at: Some(1_759_000_000_000),
            owner_sid: Some("S-1-5-21-1-1-1-1001".into()),
        };
        Ok(Page {
            items: vec![member("first.bin"), member("second.bin")],
            offset: 0,
            total: Some(2),
            partial: false,
        })
    }
}

fn build(scans: Arc<dyn ScanRegistry>, duplicates: Arc<dyn DuplicateReadApi>) -> AiToolContext {
    AiToolContext::new(
        Arc::clone(&fixture().query) as Arc<dyn QueryService>,
        scans,
        duplicates,
        NOW_MS,
    )
}

/// A finished local scan with no duplicate run.
pub fn context() -> AiToolContext {
    build(
        Arc::new(StubScans(ScanSource::Local)),
        Arc::new(NoDuplicates),
    )
}

/// The same scan, imported from an `.omniscan` package (ADR-012).
pub fn imported_context() -> AiToolContext {
    build(
        Arc::new(StubScans(ScanSource::Imported)),
        Arc::new(NoDuplicates),
    )
}

/// A finished local scan with one finished duplicate run.
pub fn context_with_duplicates() -> AiToolContext {
    build(
        Arc::new(StubScans(ScanSource::Local)),
        Arc::new(ScriptedDuplicates),
    )
}

/// A directory that really exists in the fixture, for scope-resolution tests.
pub fn some_directory(ctx: &AiToolContext, scan_id: &ScanId) -> String {
    let found = ctx
        .query
        .search_nodes(
            scan_id,
            &SearchRequest {
                filter: NodeFilter {
                    object_types: vec![ObjectType::Directory],
                    ..NodeFilter::default()
                },
                sort: SortSpec {
                    key: NodeSortKey::Path,
                    direction: SortDirection::Asc,
                },
                page: PageRequest {
                    offset: 0,
                    limit: 20,
                },
                include_totals: false,
            },
        )
        .expect("search");
    found
        .page
        .items
        .iter()
        // Skip the root: it resolves to "the whole scan", not to a node.
        .find(|entry| entry.node.display_path.len() > ROOT.len())
        .map(|entry| entry.node.display_path.clone())
        .expect("fixture has a nested directory")
}

/// An extension the fixture actually contains.
pub fn some_extension(ctx: &AiToolContext, scan_id: &ScanId) -> String {
    let found = ctx
        .query
        .extension_breakdown(scan_id, None, 10)
        .expect("extensions");
    found
        .items
        .iter()
        .find_map(|stat| stat.extension.clone())
        .expect("fixture has an extension")
}
