//! Transactional batch writer for a per-scan database.
//!
//! Implements [`ScanSink`] so any `Scanner` (mock, fixture generator, Windows)
//! can stream straight into SQLite. Each `records` batch is one transaction;
//! rollups (`directory_stats`) and totals are computed in SQL at finalize —
//! nothing is accumulated in Rust collections.

use rusqlite::{params, Connection, Transaction};

use crate::domain::{
    FileRecord, HardLinkStats, ObjectType, ScanErrorRecord, ScanMetadata, ScanProgress, ScanState,
};
use crate::error::{AppError, AppResult};
use crate::scan::{PipelineWriter, ScanSink};

use super::codec::{enum_to_text, u64_from_db, u64_to_db};
use super::retry::{with_retry, RetryPolicy};
use super::scan_db::{read_metadata, ScanDb, SCAN_DB_FTS_REBUILD, SCAN_DB_SECONDARY_INDEXES};

pub struct ScanWriter {
    db: ScanDb,
    records_written: u64,
    errors_written: u64,
    finalized: bool,
}

impl std::fmt::Debug for ScanWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanWriter")
            .field("db", &self.db)
            .field("records_written", &self.records_written)
            .field("errors_written", &self.errors_written)
            .finish()
    }
}

/// Derive the lower-case extension (no dot) the way the query service groups
/// it. Directories never have one; dot-files (`.gitignore`) count as none.
pub fn extension_of(name: &str, object_type: ObjectType) -> Option<String> {
    if object_type == ObjectType::Directory {
        return None;
    }
    let idx = name.rfind('.')?;
    if idx == 0 || idx + 1 == name.len() {
        return None;
    }
    let ext = &name[idx + 1..];
    if ext.chars().any(char::is_whitespace) || ext.len() > 32 {
        return None;
    }
    Some(ext.to_lowercase())
}

impl ScanWriter {
    /// Wrap a writable scan database. Marks the scan `running`.
    pub fn new(db: ScanDb) -> AppResult<Self> {
        if db.is_read_only() {
            return Err(AppError::database(
                "SCAN_DB_READ_ONLY",
                "Cannot write to a read-only scan database",
            ));
        }
        let mut writer = Self {
            db,
            records_written: 0,
            errors_written: 0,
            finalized: false,
        };
        writer.set_state(ScanState::Running)?;
        Ok(writer)
    }

    /// Re-attach to a database left non-terminal by a previous process
    /// (crash recovery). Does not touch the state; the caller finalizes.
    pub fn resume(db: ScanDb) -> AppResult<Self> {
        if db.is_read_only() {
            return Err(AppError::database(
                "SCAN_DB_READ_ONLY",
                "Cannot write to a read-only scan database",
            ));
        }
        let meta = db.metadata()?;
        Ok(Self {
            db,
            records_written: meta.file_count + meta.folder_count,
            errors_written: meta.error_count,
            finalized: false,
        })
    }

    pub fn db(&self) -> &ScanDb {
        &self.db
    }

    pub fn records_written(&self) -> u64 {
        self.records_written
    }

    pub fn errors_written(&self) -> u64 {
        self.errors_written
    }

    /// Insert one batch inside a single transaction.
    ///
    /// Retried on `DB_BUSY` only. A batch is one transaction, and SQLite never
    /// half-applies a statement it refused to start, so a lock refusal leaves
    /// nothing behind to conflict with the next attempt. If a commit somehow
    /// did land, the retry hits the `nodes` primary key instead and fails as a
    /// real error rather than silently double-writing -- `write_records` is the
    /// one place a lost batch would fail the whole scan (`pipeline.rs` treats a
    /// writer error as fatal), which is why the patience lives here.
    pub fn write_records(&mut self, batch: &[FileRecord]) -> AppResult<()> {
        if batch.is_empty() {
            return Ok(());
        }
        let conn = self.db.connection_mut();
        with_retry(RetryPolicy::default(), || Self::insert_records(conn, batch))?;
        self.records_written += batch.len() as u64;
        Ok(())
    }

    /// The transactional body of [`ScanWriter::write_records`], separated so it
    /// can be re-run by the retry loop. Commits or leaves nothing.
    fn insert_records(conn: &mut Connection, batch: &[FileRecord]) -> AppResult<()> {
        let mut files = 0i64;
        let mut folders = 0i64;
        let mut logical = 0i64;
        let mut allocated = 0i64;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO nodes (
                    id, parent_id, depth, name, display_path, extension, object_type,
                    logical_size, allocated_size, created_at, modified_at, attributes,
                    reparse_tag, owner_sid, file_identity, hard_link_count
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            )?;
            for r in batch {
                if r.object_type == ObjectType::Directory {
                    folders += 1;
                } else {
                    files += 1;
                    logical = logical.saturating_add(u64_to_db(r.logical_size));
                    allocated = allocated.saturating_add(r.allocated_size.map_or(0, u64_to_db));
                }
                stmt.execute(params![
                    r.node_id.0,
                    r.parent_id.map(|p| p.0),
                    i64::from(r.depth),
                    r.name,
                    r.display_path,
                    extension_of(&r.name, r.object_type),
                    r.object_type.to_db(),
                    u64_to_db(r.logical_size),
                    r.allocated_size.map(u64_to_db),
                    r.created_at,
                    r.modified_at,
                    r.attributes.map(i64::from),
                    r.reparse_tag.map(i64::from),
                    r.owner_sid,
                    r.file_identity,
                    r.hard_link_count.map(i64::from),
                ])?;
            }
        }
        // Provisional totals live in the same transaction as the rows, so a
        // reader of a running scan sees counters that match the committed rows
        // (the root scope summary is served from these while partial).
        tx.execute(
            "UPDATE scan_metadata SET
                file_count = file_count + ?1, folder_count = folder_count + ?2,
                logical_bytes = logical_bytes + ?3, allocated_bytes = allocated_bytes + ?4",
            params![files, folders, logical, allocated],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Insert scan errors (one transaction for the slice). Retried on
    /// `DB_BUSY` for the same reason as [`ScanWriter::write_records`].
    pub fn write_errors(&mut self, errors: &[ScanErrorRecord]) -> AppResult<()> {
        if errors.is_empty() {
            return Ok(());
        }
        let conn = self.db.connection_mut();
        with_retry(RetryPolicy::default(), || Self::insert_errors(conn, errors))?;
        self.errors_written += errors.len() as u64;
        Ok(())
    }

    fn insert_errors(conn: &mut Connection, errors: &[ScanErrorRecord]) -> AppResult<()> {
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO scan_errors (node_id, path, phase, os_code, message)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for e in errors {
                stmt.execute(params![
                    e.node_id.map(|n| n.0),
                    e.path,
                    e.phase,
                    e.os_code,
                    e.message
                ])?;
            }
        }
        tx.execute(
            "UPDATE scan_metadata SET error_count = error_count + ?1",
            params![errors.len() as i64],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_state(&mut self, state: ScanState) -> AppResult<()> {
        self.db.connection().execute(
            "UPDATE scan_metadata SET state = ?1",
            params![enum_to_text(&state)?],
        )?;
        Ok(())
    }

    /// Build secondary indexes, materialise `directory_stats`, recompute totals
    /// from the rows actually stored, and record the terminal state. Consumes
    /// the writer. Runs for every terminal state (including cancelled) so the
    /// partial result stays queryable.
    pub fn finalize(mut self, state: ScanState, completed_at: i64) -> AppResult<ScanDb> {
        if !state.is_terminal() {
            return Err(AppError::internal(
                "SCAN_FINALIZE_STATE",
                format!("finalize requires a terminal state, got {state:?}"),
            ));
        }
        let tx = self.db.connection_mut().transaction()?;
        for (_, sql) in SCAN_DB_SECONDARY_INDEXES {
            tx.execute_batch(sql)?;
        }
        // Substring-search index, built once from the finished `nodes` table
        // (no triggers, so inserts above paid nothing for it). Idempotent:
        // 'rebuild' discards whatever the index held before.
        tx.execute_batch(SCAN_DB_FTS_REBUILD)?;
        build_directory_stats(&tx)?;
        let totals = Totals::compute(&tx)?;
        let links = hard_link_stats(&tx, None)?;
        tx.execute(
            "UPDATE scan_metadata SET
                state = ?1, completed_at = ?2, logical_bytes = ?3, allocated_bytes = ?4,
                file_count = ?5, folder_count = ?6, error_count = ?7, aggregates_ready = 1,
                fts_ready = 1,
                allocated_unknown_count = ?8, link_entries = ?9, link_unresolved_entries = ?10,
                link_extra_entries = ?11, link_extra_logical_bytes = ?12,
                link_extra_allocated_bytes = ?13",
            params![
                enum_to_text(&state)?,
                completed_at,
                totals.logical_bytes,
                totals.allocated_bytes,
                totals.file_count,
                totals.folder_count,
                totals.error_count,
                totals.allocated_unknown_count,
                u64_to_db(links.link_entries),
                u64_to_db(links.unresolved_entries),
                u64_to_db(links.extra_entries),
                u64_to_db(links.extra_logical_bytes),
                u64_to_db(links.extra_allocated_bytes),
            ],
        )?;
        tx.commit()?;
        // Planner statistics so subtree/aggregate queries choose the right
        // indexes on large trees. Cheap relative to the scan itself.
        self.db.connection().execute_batch("ANALYZE;")?;
        self.finalized = true;
        Ok(self.db)
    }

    /// Current metadata row (useful for tests and progress reporting).
    pub fn metadata(&self) -> AppResult<ScanMetadata> {
        read_metadata(self.db.connection())
    }
}

impl ScanSink for ScanWriter {
    fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), AppError> {
        self.write_records(&batch)
    }

    fn error(&mut self, error: ScanErrorRecord) -> Result<(), AppError> {
        self.write_errors(std::slice::from_ref(&error))
    }

    fn progress(&mut self, _progress: ScanProgress) -> Result<(), AppError> {
        // Counters are maintained transactionally in `write_records` /
        // `write_errors`; progress snapshots are for the event stream only.
        Ok(())
    }
}

impl PipelineWriter for ScanWriter {
    fn write_records(&mut self, batch: &[FileRecord]) -> AppResult<()> {
        ScanWriter::write_records(self, batch)
    }

    fn write_errors(&mut self, errors: &[ScanErrorRecord]) -> AppResult<()> {
        ScanWriter::write_errors(self, errors)
    }

    fn finalize(self: Box<Self>, state: ScanState, completed_at: i64) -> AppResult<()> {
        ScanWriter::finalize(*self, state, completed_at).map(|_| ())
    }
}

struct Totals {
    logical_bytes: i64,
    allocated_bytes: i64,
    file_count: i64,
    folder_count: i64,
    error_count: i64,
    allocated_unknown_count: i64,
}

impl Totals {
    fn compute(conn: &Connection) -> AppResult<Self> {
        let (logical_bytes, allocated_bytes, file_count, folder_count, allocated_unknown_count) =
            conn.query_row(
                "SELECT
                COALESCE(SUM(CASE WHEN object_type <> 1 THEN logical_size ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN object_type <> 1 THEN allocated_size ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN object_type <> 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN object_type = 1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN object_type <> 1 AND allocated_size IS NULL THEN 1 ELSE 0 END), 0)
             FROM nodes",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                },
            )?;
        let error_count: i64 =
            conn.query_row("SELECT COUNT(*) FROM scan_errors", [], |r| r.get(0))?;
        Ok(Self {
            logical_bytes,
            allocated_bytes,
            file_count,
            folder_count,
            error_count,
            allocated_unknown_count,
        })
    }
}

/// Directory subtree rooted at the bound node, for [`hard_link_stats`]. Same
/// shape as the scoped-query CTEs in `query::sqlite` and
/// `duplicates::candidates`; the `object_type = 1` guard is what lets the
/// recursion run on `idx_nodes_dir_parent` (see `scan_db`, ADR-003).
const HARD_LINK_SUBTREE_CTE: &str = "WITH RECURSIVE sub(id) AS (
    SELECT ?1 UNION ALL
    SELECT n2.id FROM nodes n2 JOIN sub ON n2.parent_id = sub.id WHERE n2.object_type = 1
)";

/// Hard-link accounting over the whole scan (`scope == None`) or the subtree
/// rooted at `scope` (which must be expressed as a `nodes.id`); see
/// [`HardLinkStats`]. Uses `idx_nodes_hardlink`, so only multi-link rows are
/// touched — on trees without hard links this is a handful of index probes.
pub fn hard_link_stats(conn: &Connection, scope: Option<i64>) -> AppResult<HardLinkStats> {
    // Subtree membership by display_path prefix would be wrong for links; use
    // the parent chain instead (recursive CTE, bounded by depth). `sub` holds
    // directories only, so files are matched through their parent.
    let (cte, filter) = match scope {
        Some(_) => (
            HARD_LINK_SUBTREE_CTE,
            "AND n.parent_id IN (SELECT id FROM sub)",
        ),
        None => ("", ""),
    };
    let params: Vec<rusqlite::types::Value> = scope
        .into_iter()
        .map(rusqlite::types::Value::Integer)
        .collect();
    let (link_entries, unresolved_entries): (i64, i64) = conn.query_row(
        &format!(
            "{cte} SELECT COUNT(*),
                    COALESCE(SUM(CASE WHEN n.file_identity IS NULL THEN 1 ELSE 0 END), 0)
             FROM nodes n INDEXED BY idx_nodes_hardlink
             WHERE n.hard_link_count > 1 AND n.object_type <> 1 {filter}"
        ),
        rusqlite::params_from_iter(params.iter()),
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (extra_entries, extra_logical_bytes, extra_allocated_bytes): (i64, i64, i64) = conn
        .query_row(
            &format!(
                "{cte} SELECT COALESCE(SUM(g.n - 1), 0),
                        COALESCE(SUM((g.n - 1) * g.logical), 0),
                        COALESCE(SUM((g.n - 1) * g.alloc), 0)
                 FROM (
                    SELECT COUNT(*) AS n, MAX(n.logical_size) AS logical,
                           MAX(n.allocated_size) AS alloc
                    FROM nodes n INDEXED BY idx_nodes_hardlink
                    WHERE n.hard_link_count > 1 AND n.object_type <> 1
                          AND n.file_identity IS NOT NULL {filter}
                    GROUP BY n.file_identity HAVING COUNT(*) > 1
                 ) g"
            ),
            rusqlite::params_from_iter(params.iter()),
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
    Ok(HardLinkStats {
        link_entries: u64_from_db(link_entries),
        unresolved_entries: u64_from_db(unresolved_entries),
        extra_entries: u64_from_db(extra_entries),
        extra_logical_bytes: u64_from_db(extra_logical_bytes),
        extra_allocated_bytes: u64_from_db(extra_allocated_bytes),
    })
}

/// Bottom-up rollup, one statement per depth level (deepest first) so each
/// directory's row is built from its direct children plus their already
/// materialised stats. Runs entirely in SQLite; memory stays flat.
fn build_directory_stats(tx: &Transaction<'_>) -> AppResult<()> {
    tx.execute("DELETE FROM directory_stats", [])?;
    tx.execute_batch(
        "CREATE TEMP TABLE IF NOT EXISTS err_by_node (node_id INTEGER PRIMARY KEY, n INTEGER NOT NULL);
         DELETE FROM err_by_node;
         INSERT INTO err_by_node
            SELECT node_id, COUNT(*) FROM scan_errors WHERE node_id IS NOT NULL GROUP BY node_id;",
    )?;
    let max_depth: Option<i64> = tx.query_row(
        "SELECT MAX(depth) FROM nodes WHERE object_type = 1",
        [],
        |r| r.get(0),
    )?;
    let Some(max_depth) = max_depth else {
        tx.execute("DROP TABLE IF EXISTS err_by_node", [])?;
        return Ok(());
    };
    let mut stmt = tx.prepare(
        "INSERT INTO directory_stats (
            node_id, file_count, folder_count, logical_bytes, allocated_bytes_known,
            allocated_unknown_count, error_count, newest_modified_at
         )
         SELECT
            d.id,
            COALESCE(SUM(CASE WHEN c.object_type <> 1 THEN 1 ELSE 0 END), 0)
                + COALESCE(SUM(s.file_count), 0),
            COALESCE(SUM(CASE WHEN c.object_type = 1 THEN 1 ELSE 0 END), 0)
                + COALESCE(SUM(s.folder_count), 0),
            COALESCE(SUM(CASE WHEN c.object_type <> 1 THEN c.logical_size ELSE 0 END), 0)
                + COALESCE(SUM(s.logical_bytes), 0),
            COALESCE(SUM(CASE WHEN c.object_type <> 1 THEN c.allocated_size ELSE 0 END), 0)
                + COALESCE(SUM(s.allocated_bytes_known), 0),
            COALESCE(SUM(CASE WHEN c.object_type <> 1 AND c.allocated_size IS NULL THEN 1 ELSE 0 END), 0)
                + COALESCE(SUM(s.allocated_unknown_count), 0),
            COALESCE((SELECT n FROM err_by_node WHERE node_id = d.id), 0)
                + COALESCE(SUM(CASE WHEN c.object_type = 1 THEN s.error_count ELSE ec.n END), 0),
            MAX(CASE WHEN c.object_type <> 1 THEN c.modified_at ELSE s.newest_modified_at END)
         FROM nodes d
         LEFT JOIN nodes c ON c.parent_id = d.id
         LEFT JOIN directory_stats s ON s.node_id = c.id
         LEFT JOIN err_by_node ec ON ec.node_id = c.id
         WHERE d.object_type = 1 AND d.depth = ?1
         GROUP BY d.id",
    )?;
    let mut depth = max_depth;
    while depth >= 0 {
        stmt.execute(params![depth])?;
        depth -= 1;
    }
    drop(stmt);
    tx.execute("DROP TABLE IF EXISTS err_by_node", [])?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::db::scan_db::NewScan;
    use crate::domain::{NodeId, ScanId, ScanProfile, TargetKind};

    pub(crate) fn temp_writer(dir: &std::path::Path, id: &str) -> ScanWriter {
        let db = ScanDb::create(
            dir.join(format!("{id}.db")),
            &NewScan {
                scan_id: ScanId::new(id),
                root_display_path: "C:\\root".into(),
                root_internal_path: "\\\\?\\C:\\root".into(),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Quick,
                started_at: 1,
                filesystem_type: None,
                volume_identity: None,
            },
        )
        .unwrap();
        ScanWriter::new(db).unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn node(
        id: i64,
        parent: Option<i64>,
        depth: u32,
        name: &str,
        ty: ObjectType,
        size: u64,
        alloc: Option<u64>,
        modified: Option<i64>,
    ) -> FileRecord {
        FileRecord {
            node_id: NodeId(id),
            parent_id: parent.map(NodeId),
            depth,
            name: name.into(),
            display_path: format!("C:\\root\\{name}"),
            object_type: ty,
            logical_size: size,
            allocated_size: alloc,
            created_at: None,
            modified_at: modified,
            attributes: None,
            reparse_tag: None,
            owner_sid: None,
            file_identity: None,
            hard_link_count: None,
        }
    }

    #[test]
    fn extension_derivation() {
        assert_eq!(
            extension_of("a.TXT", ObjectType::File).as_deref(),
            Some("txt")
        );
        assert_eq!(
            extension_of("archive.tar.gz", ObjectType::File).as_deref(),
            Some("gz")
        );
        assert_eq!(extension_of(".gitignore", ObjectType::File), None);
        assert_eq!(extension_of("trailing.", ObjectType::File), None);
        assert_eq!(extension_of("noext", ObjectType::File), None);
        assert_eq!(extension_of("dir.v2", ObjectType::Directory), None);
    }

    #[test]
    fn writes_batches_and_materialises_rollups() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = temp_writer(tmp.path(), "s1");
        // root(1) ── a(2) ── a1.txt(3, 10, alloc 12)
        //        │        └─ deep(4) ── x.bin(5, 100, alloc None)
        //        └─ b.log(6, 5, alloc 8)
        w.write_records(&[
            node(1, None, 0, "root", ObjectType::Directory, 0, None, None),
            node(2, Some(1), 1, "a", ObjectType::Directory, 0, None, None),
            node(
                3,
                Some(2),
                2,
                "a1.txt",
                ObjectType::File,
                10,
                Some(12),
                Some(1_000),
            ),
        ])
        .unwrap();
        w.write_records(&[
            node(4, Some(2), 2, "deep", ObjectType::Directory, 0, None, None),
            node(
                5,
                Some(4),
                3,
                "x.bin",
                ObjectType::File,
                100,
                None,
                Some(5_000),
            ),
            node(
                6,
                Some(1),
                1,
                "b.log",
                ObjectType::File,
                5,
                Some(8),
                Some(2_000),
            ),
        ])
        .unwrap();
        w.write_errors(&[
            ScanErrorRecord {
                node_id: Some(NodeId(4)),
                path: "C:\\root\\a\\deep".into(),
                phase: "enumerate".into(),
                os_code: Some(5),
                message: "denied".into(),
            },
            ScanErrorRecord {
                node_id: None,
                path: "C:\\root\\ghost".into(),
                phase: "enumerate".into(),
                os_code: Some(2),
                message: "not found".into(),
            },
        ])
        .unwrap();
        assert_eq!(w.records_written(), 6);
        let partial = w.metadata().unwrap();
        assert!(partial.is_partial());
        assert_eq!(
            (
                partial.file_count,
                partial.folder_count,
                partial.logical_bytes,
                partial.allocated_bytes,
                partial.error_count
            ),
            (3, 3, 115, 20, 2),
            "provisional counters track committed rows"
        );

        let db = w.finalize(ScanState::CompletedWithErrors, 99).unwrap();
        let meta = db.metadata().unwrap();
        assert_eq!(meta.state, ScanState::CompletedWithErrors);
        assert_eq!(meta.completed_at, Some(99));
        assert_eq!(meta.file_count, 3);
        assert_eq!(meta.folder_count, 3);
        assert_eq!(meta.logical_bytes, 115);
        assert_eq!(meta.allocated_bytes, 20);
        assert_eq!(meta.error_count, 2);
        assert!(meta.aggregates_ready);

        let conn = db.connection();
        let stats = |id: i64| -> (i64, i64, i64, i64, i64, i64, Option<i64>) {
            conn.query_row(
                "SELECT file_count, folder_count, logical_bytes, allocated_bytes_known,
                        allocated_unknown_count, error_count, newest_modified_at
                 FROM directory_stats WHERE node_id = ?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .unwrap()
        };
        assert_eq!(stats(4), (1, 0, 100, 0, 1, 1, Some(5_000)));
        assert_eq!(stats(2), (2, 1, 110, 12, 1, 1, Some(5_000)));
        assert_eq!(stats(1), (3, 2, 115, 20, 1, 1, Some(5_000)));
    }

    #[test]
    fn finalize_reports_unknown_allocation_and_hard_link_accounting() {
        use crate::domain::EnrichmentState;
        let tmp = tempfile::tempdir().unwrap();
        let mut w = temp_writer(tmp.path(), "links");
        let mut linked_a = node(
            2,
            Some(1),
            1,
            "a.bin",
            ObjectType::File,
            100,
            Some(4_096),
            None,
        );
        let mut linked_b = node(
            3,
            Some(1),
            1,
            "b.bin",
            ObjectType::File,
            100,
            Some(4_096),
            None,
        );
        let ident = vec![9u8; 24];
        for r in [&mut linked_a, &mut linked_b] {
            r.file_identity = Some(ident.clone());
            r.hard_link_count = Some(2);
        }
        // Multi-link file whose identity was unavailable: cannot be deduplicated.
        let mut orphan = node(4, Some(1), 1, "c.bin", ObjectType::File, 50, None, None);
        orphan.hard_link_count = Some(3);
        let mut solo = node(
            5,
            Some(1),
            1,
            "d.bin",
            ObjectType::File,
            10,
            Some(4_096),
            None,
        );
        solo.hard_link_count = Some(1);
        solo.file_identity = Some(vec![1u8; 24]);
        w.write_records(&[
            node(1, None, 0, "root", ObjectType::Directory, 0, None, None),
            linked_a,
            linked_b,
            orphan,
            solo,
        ])
        .unwrap();
        let db = w.finalize(ScanState::Completed, 5).unwrap();
        let meta = db.metadata().unwrap();
        assert_eq!(meta.file_count, 4);
        assert_eq!(
            meta.logical_bytes, 260,
            "entry/logical view counts every name"
        );
        assert_eq!(meta.allocated_bytes, 3 * 4_096);
        assert_eq!(meta.allocated_unknown_count, 1);
        assert!(!crate::scan::summary::allocated_available(&meta));
        assert_eq!(meta.owner_state, EnrichmentState::NotCollected);
        let links = meta.hard_links;
        assert_eq!(links.link_entries, 3);
        assert_eq!(links.unresolved_entries, 1);
        assert_eq!(links.extra_entries, 1);
        assert_eq!(links.extra_logical_bytes, 100);
        assert_eq!(links.extra_allocated_bytes, 4_096);
        assert!(!links.physical_is_exact());
        // Scope query agrees with the finalize figures for the root subtree.
        assert_eq!(hard_link_stats(db.connection(), Some(1)).unwrap(), links);
        // A subtree with no links reports zeros without touching the table.
        assert_eq!(
            hard_link_stats(db.connection(), Some(5)).unwrap(),
            HardLinkStats::default()
        );
    }

    #[test]
    fn hard_link_subtree_cte_recurses_over_directory_index() {
        let tmp = tempfile::tempdir().unwrap();
        let mut w = temp_writer(tmp.path(), "s-cte");
        w.write_records(&[
            node(1, None, 0, "root", ObjectType::Directory, 0, None, None),
            node(2, Some(1), 1, "sub", ObjectType::Directory, 0, None, None),
            node(3, Some(2), 2, "a.bin", ObjectType::File, 1, None, None),
        ])
        .unwrap();
        let db = w.finalize(ScanState::Completed, 3).unwrap();
        let plan: Vec<String> = db
            .connection()
            .prepare(&format!(
                "EXPLAIN QUERY PLAN {HARD_LINK_SUBTREE_CTE} SELECT COUNT(*) FROM sub"
            ))
            .unwrap()
            .query_map([1i64], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert!(
            plan.iter().any(|d| d.contains("idx_nodes_dir_parent")),
            "subtree recursion must use the directory-only index, got {plan:?}"
        );
        // Files pulled into `sub` are wasted parent_id probes; only directories
        // belong there.
        let members: Vec<i64> = db
            .connection()
            .prepare(&format!(
                "{HARD_LINK_SUBTREE_CTE} SELECT id FROM sub ORDER BY id"
            ))
            .unwrap()
            .query_map([1i64], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(members, vec![1, 2]);
    }

    #[test]
    fn finalize_rejects_non_terminal_state() {
        let tmp = tempfile::tempdir().unwrap();
        let w = temp_writer(tmp.path(), "s2");
        let err = w.finalize(ScanState::Running, 1).unwrap_err();
        assert_eq!(err.code, "SCAN_FINALIZE_STATE");
    }
}
