//! Where an elevated helper's enumeration actually lands: one scan's own
//! SQLite database, re-finalized after the graft exactly the way it was
//! finalized the first time.
//!
//! [`ElevationIndex::open`] is the one place `elevation::graft::GraftState`
//! meets a database: it resolves the anchor row, the id base and the anchor's
//! existing children (all against the reserved id range or the anchor's own
//! row, never a full-table scan), then hands back a graft whose
//! [`ElevationGraft::finish`] re-runs [`ScanWriter::finalize`] with the scan's
//! *pre-graft* state — idempotent, because `finalize` already has to be for
//! crash recovery, so paying that cost twice for one elevation buys real
//! consistency rather than a special case.
//!
//! Nothing here reaches `AppState`: [`SqliteElevationIndex`] is built from the
//! three handles it actually needs ([`AppDirs`], the catalog and the query
//! cache), the same discipline `elevation::client` already applies to the
//! elevation client itself.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use omnispace_helper::client::{Child, Dir, EntrySink, SinkError};
use omnispace_helper::protocol::{DirEntry, RefusalCode};
use rusqlite::{params, OptionalExtension};

use crate::db::{AppDirs, CatalogDb, ScanDb, ScanWriter};
use crate::domain::{NodeId, ObjectType, ScanId, ScanState};
use crate::error::{AppError, AppResult};
use crate::query::SqliteQueryService;
use crate::scan::summary::allocated_available;
use crate::scan::traits::ScanSink;

use super::graft::{
    graft_entries, graft_not_read, graft_refused, Anchor, ExistingChild, GraftState,
    ELEVATED_NODE_ID_BASE, ELEVATION_ROOT_NOT_IN_SCAN,
};

/// The scan an elevation was requested for has not reached a terminal state.
/// Checked here (again — `commands::elevation::start` checks the same thing
/// before the UAC prompt) because a graft attaches to a scan's *final* rows;
/// re-finalizing over one a live pipeline is still writing to would race it.
pub const ELEVATION_SCAN_NOT_FINISHED: &str = "ELEVATION_SCAN_NOT_FINISHED";

/// Where an elevated task's enumeration is written.
///
/// One method, deliberately: everything about *how* a graft is written back —
/// batching, the anchor, id allocation, re-finalizing — is `open`'s problem,
/// so the caller (`elevation::mod`'s service) never touches SQL.
pub trait ElevationIndex: Send + Sync {
    fn open(&self, scan_id: &ScanId, root: &str) -> AppResult<Box<dyn ElevationGraft>>;
}

/// One elevated task's write handle onto a scan.
pub trait ElevationGraft {
    /// The sink the walk drives. Borrowed rather than returned by value so
    /// the graft can still answer `entries_seen`/`finish` afterwards.
    fn sink(&mut self) -> &mut dyn EntrySink;
    /// Entries reported so far — read after `ElevationSession::run` returns,
    /// whatever the outcome.
    fn entries_seen(&self) -> u64;
    /// Re-finalize the scan and refresh its catalog row. Called exactly once,
    /// regardless of whether the session that fed this graft succeeded: rows
    /// already written stay committed and queryable either way.
    fn finish(self: Box<Self>, completed_at: i64) -> AppResult<()>;
}

/// Shared with `commands::elevation::start`, which checks this before the UAC
/// prompt so the user is not left waiting for a helper that a scan still in
/// progress would only have refused a moment later. One function keeps the
/// message identical at both call sites rather than trusting two literals to
/// stay in step.
pub fn scan_not_finished() -> AppError {
    AppError::validation(
        ELEVATION_SCAN_NOT_FINISHED,
        "This scan has not finished yet.",
    )
    .with_details(
        "An elevated re-read attaches to a scan's final rows. Wait for the scan to finish, or \
         cancel it, before requesting elevation for one of its folders.",
    )
}

fn root_not_in_scan(root: &str) -> AppError {
    AppError::validation(
        ELEVATION_ROOT_NOT_IN_SCAN,
        "This folder is not part of the scan the elevation was requested for.",
    )
    .with_details(root.to_string())
}

// ---------------------------------------------------------------------------
// The real implementation
// ---------------------------------------------------------------------------

pub struct SqliteElevationIndex {
    dirs: AppDirs,
    catalog: Arc<Mutex<CatalogDb>>,
    query: Arc<SqliteQueryService>,
}

impl SqliteElevationIndex {
    pub fn new(
        dirs: AppDirs,
        catalog: Arc<Mutex<CatalogDb>>,
        query: Arc<SqliteQueryService>,
    ) -> Self {
        Self {
            dirs,
            catalog,
            query,
        }
    }
}

impl ElevationIndex for SqliteElevationIndex {
    fn open(&self, scan_id: &ScanId, root: &str) -> AppResult<Box<dyn ElevationGraft>> {
        let path = self.dirs.scan_db(scan_id)?;
        let db = ScanDb::open(&path)?;
        let meta = db.metadata()?;
        // Revalidate before mutation: `commands::elevation::start` checked
        // this before the UAC prompt, but the prompt is slow and the scan's
        // own state can change while the user is looking at it.
        if !meta.state.is_terminal() {
            return Err(scan_not_finished());
        }
        let pre_graft_state = meta.state;
        let pre_graft_completed_at = meta.completed_at;
        let writer = ScanWriter::resume(db)?;

        let anchor: Option<Anchor> = writer
            .db()
            .connection()
            .query_row(
                "SELECT id, depth FROM nodes WHERE display_path = ?1 AND object_type IN (1, 2) \
                 ORDER BY id LIMIT 1",
                params![root],
                |row| {
                    let id: i64 = row.get(0)?;
                    let depth: i64 = row.get(1)?;
                    Ok(Anchor {
                        node_id: NodeId(id),
                        depth: u32::try_from(depth).unwrap_or(u32::MAX),
                    })
                },
            )
            .optional()?;
        let anchor = anchor.ok_or_else(|| root_not_in_scan(root))?;

        // Continue after every previous elevated graft on this scan: the
        // query only ever reads the reserved range, so a fresh scan (no
        // elevated rows yet) starts exactly at the base.
        let next_id: i64 = writer.db().connection().query_row(
            "SELECT COALESCE(MAX(id), ?1 - 1) + 1 FROM nodes WHERE id >= ?1",
            params![ELEVATED_NODE_ID_BASE],
            |row| row.get(0),
        )?;

        // Only the anchor can already have children (a listing that broke
        // part-way through); read once, up front, rather than a query per
        // entry. `id` and `object_type` ride along so a duplicate directory
        // can still be queued for descent at its existing id (see the graft
        // module's "Duplicates" doc) instead of leaving its subtree unread.
        let existing_children: HashMap<String, ExistingChild> = {
            let conn = writer.db().connection();
            let mut stmt =
                conn.prepare("SELECT name, id, object_type FROM nodes WHERE parent_id = ?1")?;
            let rows = stmt.query_map(params![anchor.node_id.0], |row| {
                let name: String = row.get(0)?;
                let node_id: i64 = row.get(1)?;
                let object_type: i64 = row.get(2)?;
                Ok((
                    name,
                    ExistingChild {
                        node_id: NodeId(node_id),
                        is_directory: ObjectType::from_db(object_type) == ObjectType::Directory,
                    },
                ))
            })?;
            rows.collect::<Result<_, _>>()?
        };

        Ok(Box::new(SqliteGraft {
            state: GraftState::new(root.to_string(), anchor, next_id, existing_children),
            writer,
            scan_id: scan_id.clone(),
            pre_graft_state,
            pre_graft_completed_at,
            catalog: Arc::clone(&self.catalog),
            query: Arc::clone(&self.query),
        }))
    }
}

struct SqliteGraft {
    state: GraftState,
    writer: ScanWriter,
    scan_id: ScanId,
    /// The scan's own state before this graft touched it. `finish` re-enters
    /// `ScanWriter::finalize` with this, not `ScanState::Completed`, so
    /// elevating one denied folder in an otherwise-failed scan does not
    /// silently launder its outcome.
    pre_graft_state: ScanState,
    /// The scan's own `completed_at` before this graft touched it. `finish`
    /// re-enters `ScanWriter::finalize` with this, not the elevation's own
    /// finish time, so elevating one denied folder years after a scan ran
    /// does not make it look like the scan itself just ran (duration display,
    /// Recent Scans ordering).
    pre_graft_completed_at: Option<i64>,
    catalog: Arc<Mutex<CatalogDb>>,
    query: Arc<SqliteQueryService>,
}

impl EntrySink for SqliteGraft {
    fn root(&self) -> Dir {
        self.state.root()
    }

    fn entries(
        &mut self,
        dir: &Dir,
        entries: Vec<DirEntry>,
        truncated: bool,
    ) -> Result<Vec<Child>, SinkError> {
        graft_entries(&mut self.state, &mut self.writer, dir, entries, truncated)
    }

    fn refused(&mut self, dir: &Dir, code: RefusalCode, message: &str) -> Result<(), SinkError> {
        graft_refused(&mut self.writer, dir, code, message)
    }

    fn not_read(&mut self, dir: &Dir, reason: &str) -> Result<(), SinkError> {
        graft_not_read(&mut self.writer, dir, reason)
    }
}

impl ElevationGraft for SqliteGraft {
    fn sink(&mut self) -> &mut dyn EntrySink {
        self
    }

    fn entries_seen(&self) -> u64 {
        self.state.entries_seen()
    }

    fn finish(self: Box<Self>, completed_at: i64) -> AppResult<()> {
        // The pre-graft state and completed_at are preserved: this graft
        // only attaches new rows to a scan that already finished, it does
        // not re-run the scan, so the scan's own completion time must not
        // become the moment the elevation happened to wrap up. `completed_at`
        // is used only as a defensive fallback for the case (should not
        // happen, since finalize always sets it for every terminal state)
        // where the pre-graft metadata had none.
        let completed_at = self.pre_graft_completed_at.unwrap_or(completed_at);
        let db = self.writer.finalize(self.pre_graft_state, completed_at)?;
        let meta = db.metadata()?;
        {
            let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(mut row) = catalog.get_scan(&self.scan_id)? {
                row.apply_metadata(&meta, allocated_available(&meta));
                catalog.upsert_scan(&row)?;
            }
        }
        // The cached read-only connection (if any) still has the pre-graft
        // page count; drop it so the next query reopens against the
        // re-finalized file rather than serving stale rows or index/page
        // mismatches from the file this process just changed underneath it.
        self.query.evict(&self.scan_id);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The fake
// ---------------------------------------------------------------------------

#[derive(Default)]
struct InMemorySink {
    records: Vec<crate::domain::FileRecord>,
    errors: Vec<crate::domain::ScanErrorRecord>,
}

impl ScanSink for InMemorySink {
    fn records(&mut self, batch: Vec<crate::domain::FileRecord>) -> Result<(), AppError> {
        self.records.extend(batch);
        Ok(())
    }

    fn error(&mut self, error: crate::domain::ScanErrorRecord) -> Result<(), AppError> {
        self.errors.push(error);
        Ok(())
    }

    fn progress(&mut self, _progress: crate::domain::ScanProgress) -> Result<(), AppError> {
        Ok(())
    }
}

struct FakeGraft {
    state: GraftState,
    sink: InMemorySink,
    /// Scripted `finish()` outcome — lets `elevation::mod`'s service tests
    /// exercise a re-finalize failure without a real database to break.
    finish_failure: Option<AppError>,
}

impl EntrySink for FakeGraft {
    fn root(&self) -> Dir {
        self.state.root()
    }

    fn entries(
        &mut self,
        dir: &Dir,
        entries: Vec<DirEntry>,
        truncated: bool,
    ) -> Result<Vec<Child>, SinkError> {
        graft_entries(&mut self.state, &mut self.sink, dir, entries, truncated)
    }

    fn refused(&mut self, dir: &Dir, code: RefusalCode, message: &str) -> Result<(), SinkError> {
        graft_refused(&mut self.sink, dir, code, message)
    }

    fn not_read(&mut self, dir: &Dir, reason: &str) -> Result<(), SinkError> {
        graft_not_read(&mut self.sink, dir, reason)
    }
}

impl ElevationGraft for FakeGraft {
    fn sink(&mut self) -> &mut dyn EntrySink {
        self
    }

    fn entries_seen(&self) -> u64 {
        self.state.entries_seen()
    }

    fn finish(self: Box<Self>, _completed_at: i64) -> AppResult<()> {
        match self.finish_failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

/// In-memory stand-in for tests: no database, no filesystem. Anchors every
/// root at a fixed synthetic node so `elevation::mod`'s service tests can
/// exercise the real `ElevationIndex` seam without SQLite.
pub struct FakeElevationIndex {
    calls: Mutex<Vec<(ScanId, String)>>,
    refuse: Option<AppError>,
    finish_failure: Option<AppError>,
}

impl FakeElevationIndex {
    pub fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            refuse: None,
            finish_failure: None,
        }
    }

    /// Every `open` after this refuses with `err` instead of building a
    /// graft — for the pre-consent refusal paths (`ELEVATION_SCAN_NOT_FINISHED`,
    /// `ELEVATION_ROOT_NOT_IN_SCAN`) that a real index can hit.
    pub fn refusing(err: AppError) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            refuse: Some(err),
            finish_failure: None,
        }
    }

    /// `open` succeeds and the graft accepts entries normally, but its
    /// `finish()` fails with `err` — the re-finalize failure this fake
    /// otherwise cannot produce without a real database, used to prove issue
    /// #27's "a finalize failure must not vanish" for both the cancelled and
    /// the session-already-failed paths through `ElevationService::start`.
    pub fn failing_finish(err: AppError) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            refuse: None,
            finish_failure: Some(err),
        }
    }

    pub fn calls(&self) -> Vec<(ScanId, String)> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Default for FakeElevationIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl ElevationIndex for FakeElevationIndex {
    fn open(&self, scan_id: &ScanId, root: &str) -> AppResult<Box<dyn ElevationGraft>> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((scan_id.clone(), root.to_string()));
        if let Some(err) = &self.refuse {
            return Err(err.clone());
        }
        let anchor = Anchor {
            node_id: NodeId(1),
            depth: 0,
        };
        Ok(Box::new(FakeGraft {
            state: GraftState::new(root.to_string(), anchor, 1_000_000, HashMap::new()),
            sink: InMemorySink::default(),
            finish_failure: self.finish_failure.clone(),
        }))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::db::scan_db::NewScan;
    use crate::domain::{ObjectType, ScanProfile, TargetKind};

    fn temp_dirs() -> (tempfile::TempDir, AppDirs) {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path());
        dirs.ensure().unwrap();
        (tmp, dirs)
    }

    fn new_scan_db(dirs: &AppDirs, id: &str) -> ScanDb {
        ScanDb::create(
            dirs.scan_db(&ScanId::new(id)).unwrap(),
            &NewScan {
                scan_id: ScanId::new(id),
                root_display_path: r"C:\root".into(),
                root_internal_path: r"\\?\C:\root".into(),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Quick,
                started_at: 1,
                filesystem_type: None,
                volume_identity: None,
            },
        )
        .unwrap()
    }

    /// Build a finalized scan whose root has one directory ("den") the
    /// unelevated walker could not read — the shape `denied_paths` already
    /// assumes: the directory itself has a row, and only its listing failed.
    fn seeded_and_finalized_scan(dirs: &AppDirs, id: &str) -> NodeId {
        let db = new_scan_db(dirs, id);
        let mut writer = ScanWriter::new(db).unwrap();
        writer
            .write_records(&[crate::domain::FileRecord {
                node_id: NodeId(2),
                parent_id: Some(NodeId(1)),
                depth: 1,
                name: "den".into(),
                display_path: r"C:\root\den".into(),
                object_type: ObjectType::Directory,
                logical_size: 0,
                allocated_size: None,
                created_at: None,
                modified_at: None,
                attributes: None,
                reparse_tag: None,
                owner_sid: None,
                file_identity: None,
                hard_link_count: None,
            }])
            .unwrap();
        writer
            .write_errors(&[crate::domain::ScanErrorRecord {
                node_id: Some(NodeId(2)),
                path: r"C:\root\den".into(),
                phase: "enumerate".into(),
                os_code: Some(5),
                message: "Access is denied.".into(),
            }])
            .unwrap();
        writer
            .finalize(crate::domain::ScanState::CompletedWithErrors, 100)
            .unwrap();
        NodeId(2)
    }

    fn index(
        dirs: &AppDirs,
    ) -> (
        SqliteElevationIndex,
        Arc<Mutex<CatalogDb>>,
        Arc<SqliteQueryService>,
    ) {
        let catalog = Arc::new(Mutex::new(CatalogDb::open_in_memory().unwrap()));
        let query = Arc::new(SqliteQueryService::new(dirs.clone()));
        let idx = SqliteElevationIndex::new(dirs.clone(), Arc::clone(&catalog), Arc::clone(&query));
        (idx, catalog, query)
    }

    fn dir_entry(name: &str, is_dir: bool) -> DirEntry {
        DirEntry {
            name: name.into(),
            is_dir,
            is_reparse: false,
            size: if is_dir { 0 } else { 123 },
            modified_ms: None,
        }
    }

    fn catalog_row(id: &str) -> crate::db::CatalogScan {
        crate::db::CatalogScan {
            scan_id: ScanId::new(id),
            display_name: "Scan".into(),
            display_path: r"C:\root".into(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Quick,
            source: crate::domain::ScanSource::Local,
            state: crate::domain::ScanState::CompletedWithErrors,
            started_at: 1,
            completed_at: Some(100),
            file_count: 0,
            folder_count: 1,
            logical_bytes: 0,
            allocated_bytes: Some(0),
            error_count: 1,
            db_file: format!("scans/{id}.db"),
            phase: None,
            heartbeat_at: None,
            paused_ms: 0,
            failure: None,
            stale_at: None,
        }
    }

    #[test]
    fn opening_an_unfinished_scan_is_refused() {
        let (_tmp, dirs) = temp_dirs();
        let db = new_scan_db(&dirs, "running");
        ScanWriter::new(db).unwrap(); // leaves the scan `Running`, never finalized
        let (idx, _catalog, _query) = index(&dirs);
        let err = idx
            .open(&ScanId::new("running"), r"C:\root\den")
            .err()
            .expect("a scan still running must be refused");
        assert_eq!(err.code, ELEVATION_SCAN_NOT_FINISHED);
    }

    #[test]
    fn opening_an_unknown_root_is_refused() {
        let (_tmp, dirs) = temp_dirs();
        seeded_and_finalized_scan(&dirs, "s1");
        let (idx, _catalog, _query) = index(&dirs);
        let err = idx
            .open(&ScanId::new("s1"), r"C:\root\nope")
            .err()
            .expect("a root with no row in this scan must be refused");
        assert_eq!(err.code, ELEVATION_ROOT_NOT_IN_SCAN);
    }

    #[test]
    fn a_graft_writes_children_under_the_anchor_and_refinalizes() {
        let (_tmp, dirs) = temp_dirs();
        seeded_and_finalized_scan(&dirs, "s1");
        let (idx, catalog, _query) = index(&dirs);
        catalog
            .lock()
            .unwrap()
            .upsert_scan(&catalog_row("s1"))
            .unwrap();

        let mut graft = idx.open(&ScanId::new("s1"), r"C:\root\den").unwrap();
        let root = graft.sink().root();
        assert_eq!(root.path, r"C:\root\den");
        assert_eq!(root.depth, 1, "the anchor's own depth, from its row");

        let children = graft
            .sink()
            .entries(
                &root,
                vec![dir_entry("a.txt", false), dir_entry("sub", true)],
                false,
            )
            .unwrap();
        assert_eq!(
            children.len(),
            1,
            "only the directory is queued for descent"
        );
        assert_eq!(graft.entries_seen(), 2);

        // Descend one level, exactly as `walk` would from the child key the
        // sink just handed back.
        let sub = Dir {
            path: r"C:\root\den\sub".into(),
            key: children[0].key,
            depth: 2,
        };
        graft
            .sink()
            .entries(&sub, vec![dir_entry("nested.txt", false)], false)
            .unwrap();
        assert_eq!(graft.entries_seen(), 3);

        graft.finish(200).unwrap();

        // The new rows landed under the real parent chain, at ids above the
        // reserved base, and the scan was re-finalized: totals recomputed
        // over the grafted rows too.
        let db = ScanDb::open(dirs.scan_db(&ScanId::new("s1")).unwrap()).unwrap();
        let conn = db.connection();
        let names: Vec<String> = conn
            .prepare("SELECT name FROM nodes WHERE parent_id = 2 ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(names, vec!["a.txt".to_string(), "sub".to_string()]);

        let nested_parent: i64 = conn
            .query_row(
                "SELECT parent_id FROM nodes WHERE name = 'nested.txt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let sub_id: i64 = conn
            .query_row("SELECT id FROM nodes WHERE name = 'sub'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            nested_parent, sub_id,
            "nested.txt hangs off the grafted sub/"
        );
        assert!(sub_id >= ELEVATED_NODE_ID_BASE);

        let meta = db.metadata().unwrap();
        assert_eq!(meta.state, crate::domain::ScanState::CompletedWithErrors);
        // The scan finished at 100 before this graft ever ran; `finish(200)`
        // is when the *elevation* wrapped up, and must not overwrite when
        // the scan itself did (duration display, Recent Scans ordering).
        assert_eq!(
            meta.completed_at,
            Some(100),
            "a graft preserves the scan's own completed_at, not the elevation's finish time"
        );
        assert_eq!(meta.file_count, 2, "a.txt and nested.txt");
        assert!(meta.aggregates_ready, "finalize must have re-run");

        let updated = catalog
            .lock()
            .unwrap()
            .get_scan(&ScanId::new("s1"))
            .unwrap()
            .unwrap();
        assert_eq!(
            updated.file_count, 2,
            "the catalog row must reflect the graft too"
        );
        assert_eq!(updated.completed_at, Some(100));
    }

    #[test]
    fn a_duplicate_directory_under_the_anchor_is_still_descended_into() {
        // "sub" already has a row under the anchor ("den") because the
        // original listing reported it before breaking part-way through —
        // its own contents were never read and it has no scan_errors row of
        // its own. When the elevated helper reports "sub" again, the graft
        // must not write a duplicate row, but it must still let the walk
        // descend into "sub" (reusing its existing id) or that whole
        // subtree stays silently unread with nothing explaining why.
        let (_tmp, dirs) = temp_dirs();
        let den_id = seeded_and_finalized_scan(&dirs, "s1");
        let db = ScanDb::open(dirs.scan_db(&ScanId::new("s1")).unwrap()).unwrap();
        let mut writer = ScanWriter::resume(db).unwrap();
        writer
            .write_records(&[crate::domain::FileRecord {
                node_id: NodeId(3),
                parent_id: Some(den_id),
                depth: 2,
                name: "sub".into(),
                display_path: r"C:\root\den\sub".into(),
                object_type: ObjectType::Directory,
                logical_size: 0,
                allocated_size: None,
                created_at: None,
                modified_at: None,
                attributes: None,
                reparse_tag: None,
                owner_sid: None,
                file_identity: None,
                hard_link_count: None,
            }])
            .unwrap();
        writer
            .finalize(crate::domain::ScanState::CompletedWithErrors, 100)
            .unwrap();

        let (idx, catalog, _query) = index(&dirs);
        catalog
            .lock()
            .unwrap()
            .upsert_scan(&catalog_row("s1"))
            .unwrap();

        let mut graft = idx.open(&ScanId::new("s1"), r"C:\root\den").unwrap();
        let root = graft.sink().root();
        let children = graft
            .sink()
            .entries(
                &root,
                vec![dir_entry("sub", true), dir_entry("new.txt", false)],
                false,
            )
            .unwrap();
        assert_eq!(
            children.len(),
            1,
            "the duplicate directory must still be queued for descent"
        );
        assert_eq!(children[0].name, "sub");
        assert_eq!(
            children[0].key, 3,
            "descent must reuse sub's existing id, not allocate a new one"
        );

        // Descend using the key the sink handed back, exactly as `walk`
        // would.
        let sub = Dir {
            path: r"C:\root\den\sub".into(),
            key: children[0].key,
            depth: 2,
        };
        graft
            .sink()
            .entries(&sub, vec![dir_entry("leaf.txt", false)], false)
            .unwrap();
        graft.finish(200).unwrap();

        let db = ScanDb::open(dirs.scan_db(&ScanId::new("s1")).unwrap()).unwrap();
        let conn = db.connection();
        let sub_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM nodes WHERE name = 'sub' AND parent_id = ?1",
                params![den_id.0],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(sub_count, 1, "sub must not be duplicated");

        let leaf_parent: i64 = conn
            .query_row(
                "SELECT parent_id FROM nodes WHERE name = 'leaf.txt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            leaf_parent, 3,
            "leaf.txt must hang off sub's existing id, proving the subtree was actually read"
        );
    }

    #[test]
    fn a_second_graft_continues_the_id_sequence() {
        let (_tmp, dirs) = temp_dirs();
        seeded_and_finalized_scan(&dirs, "s1");
        let (idx, catalog, _query) = index(&dirs);
        catalog
            .lock()
            .unwrap()
            .upsert_scan(&catalog_row("s1"))
            .unwrap();

        {
            let mut graft = idx.open(&ScanId::new("s1"), r"C:\root\den").unwrap();
            let root = graft.sink().root();
            graft
                .sink()
                .entries(&root, vec![dir_entry("first.txt", false)], false)
                .unwrap();
            graft.finish(150).unwrap();
        }
        {
            let mut graft = idx.open(&ScanId::new("s1"), r"C:\root\den").unwrap();
            let root = graft.sink().root();
            graft
                .sink()
                .entries(&root, vec![dir_entry("second.txt", false)], false)
                .unwrap();
            graft.finish(200).unwrap();
        }

        let db = ScanDb::open(dirs.scan_db(&ScanId::new("s1")).unwrap()).unwrap();
        let (first_id, second_id): (i64, i64) = (
            db.connection()
                .query_row("SELECT id FROM nodes WHERE name = 'first.txt'", [], |r| {
                    r.get(0)
                })
                .unwrap(),
            db.connection()
                .query_row("SELECT id FROM nodes WHERE name = 'second.txt'", [], |r| {
                    r.get(0)
                })
                .unwrap(),
        );
        assert!(
            second_id > first_id,
            "the second graft must continue after the first, not restart at the base"
        );
    }

    #[test]
    fn the_anchors_existing_children_are_not_duplicated_by_a_second_graft() {
        let (_tmp, dirs) = temp_dirs();
        seeded_and_finalized_scan(&dirs, "s1");
        let (idx, catalog, _query) = index(&dirs);
        catalog
            .lock()
            .unwrap()
            .upsert_scan(&catalog_row("s1"))
            .unwrap();

        for _ in 0..2 {
            let mut graft = idx.open(&ScanId::new("s1"), r"C:\root\den").unwrap();
            let root = graft.sink().root();
            graft
                .sink()
                .entries(&root, vec![dir_entry("repeat.txt", false)], false)
                .unwrap();
            graft.finish(150).unwrap();
        }

        let db = ScanDb::open(dirs.scan_db(&ScanId::new("s1")).unwrap()).unwrap();
        let count: i64 = db
            .connection()
            .query_row(
                "SELECT COUNT(*) FROM nodes WHERE name = 'repeat.txt'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1, "a repeated listing must not duplicate the row");
    }

    // -- FakeElevationIndex ---------------------------------------------------

    #[test]
    fn the_fake_records_every_call_and_answers_with_a_working_graft() {
        let idx = FakeElevationIndex::new();
        let mut graft = idx.open(&ScanId::new("s1"), r"C:\root\den").unwrap();
        let root = graft.sink().root();
        graft
            .sink()
            .entries(&root, vec![dir_entry("a.txt", false)], false)
            .unwrap();
        assert_eq!(graft.entries_seen(), 1);
        graft.finish(1).unwrap();
        assert_eq!(
            idx.calls(),
            vec![(ScanId::new("s1"), r"C:\root\den".to_string())]
        );
    }

    #[test]
    fn a_refusing_fake_never_builds_a_graft() {
        let idx = FakeElevationIndex::refusing(AppError::validation(
            ELEVATION_SCAN_NOT_FINISHED,
            "not finished",
        ));
        let err = idx.open(&ScanId::new("s1"), r"C:\root\den").err().unwrap();
        assert_eq!(err.code, ELEVATION_SCAN_NOT_FINISHED);
        assert_eq!(idx.calls().len(), 1, "the call is still recorded");
    }
}
