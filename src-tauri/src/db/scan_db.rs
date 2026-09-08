//! One SQLite database per scan (ARCHITECTURE.md §8, ADR-001).
//!
//! `ScanDb` owns a connection to exactly one scan file. Writers use
//! [`crate::db::ScanWriter`]; readers use [`crate::query::SqliteQueryService`].
//! Concurrent scans never share a file, so writer contention is per scan.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::domain::{HardLinkStats, ScanId, ScanMetadata, ScanProfile, ScanState, TargetKind};
use crate::error::{AppError, AppResult};

use super::codec::{enum_from_text, enum_to_text, u64_from_db};
use super::migrations::{apply_migrations, current_version, Migration};

/// Versioned schema for a per-scan database. Append only; never edit a shipped step.
pub const SCAN_DB_MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "scan_core",
        sql: r#"
CREATE TABLE scan_metadata (
    scan_id            TEXT PRIMARY KEY NOT NULL,
    root_display_path  TEXT NOT NULL,
    root_internal_path TEXT NOT NULL,
    target_kind        TEXT NOT NULL,
    profile            TEXT NOT NULL,
    started_at         INTEGER NOT NULL,
    completed_at       INTEGER,
    state              TEXT NOT NULL,
    filesystem_type    TEXT,
    volume_identity    TEXT,
    logical_bytes      INTEGER NOT NULL DEFAULT 0,
    allocated_bytes    INTEGER NOT NULL DEFAULT 0,
    file_count         INTEGER NOT NULL DEFAULT 0,
    folder_count       INTEGER NOT NULL DEFAULT 0,
    error_count        INTEGER NOT NULL DEFAULT 0,
    aggregates_ready   INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE nodes (
    id              INTEGER PRIMARY KEY,
    parent_id       INTEGER,
    depth           INTEGER NOT NULL,
    name            TEXT NOT NULL,
    display_path    TEXT NOT NULL,
    extension       TEXT,
    object_type     INTEGER NOT NULL,
    logical_size    INTEGER NOT NULL DEFAULT 0,
    allocated_size  INTEGER,
    created_at      INTEGER,
    modified_at     INTEGER,
    attributes      INTEGER,
    reparse_tag     INTEGER,
    owner_sid       TEXT,
    file_identity   BLOB,
    hard_link_count INTEGER,
    flags           INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE scan_errors (
    id       INTEGER PRIMARY KEY,
    node_id  INTEGER,
    path     TEXT NOT NULL,
    phase    TEXT NOT NULL,
    os_code  INTEGER,
    message  TEXT NOT NULL
);

CREATE TABLE directory_stats (
    node_id                 INTEGER PRIMARY KEY NOT NULL,
    file_count              INTEGER NOT NULL DEFAULT 0,
    folder_count            INTEGER NOT NULL DEFAULT 0,
    logical_bytes           INTEGER NOT NULL DEFAULT 0,
    allocated_bytes_known   INTEGER NOT NULL DEFAULT 0,
    allocated_unknown_count INTEGER NOT NULL DEFAULT 0,
    error_count             INTEGER NOT NULL DEFAULT 0,
    newest_modified_at      INTEGER
);

-- Only the indexes the writer and partial-scan reads need. Secondary
-- (covering) indexes are built by `ScanWriter::finalize` after the bulk load —
-- see `SCAN_DB_SECONDARY_INDEXES` and docs/adr/ADR-003 for the measurements.
CREATE INDEX idx_nodes_parent     ON nodes(parent_id);
CREATE INDEX idx_nodes_type_depth ON nodes(object_type, depth);
CREATE INDEX idx_errors_node      ON scan_errors(node_id);
"#,
    },
    Migration {
        version: 2,
        name: "enrichment_owner_names_and_link_stats",
        sql: r#"
ALTER TABLE scan_metadata ADD COLUMN allocated_unknown_count    INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scan_metadata ADD COLUMN owner_state                TEXT    NOT NULL DEFAULT 'notCollected';
ALTER TABLE scan_metadata ADD COLUMN link_entries               INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scan_metadata ADD COLUMN link_unresolved_entries    INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scan_metadata ADD COLUMN link_extra_entries         INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scan_metadata ADD COLUMN link_extra_logical_bytes   INTEGER NOT NULL DEFAULT 0;
ALTER TABLE scan_metadata ADD COLUMN link_extra_allocated_bytes INTEGER NOT NULL DEFAULT 0;

-- Cached SID -> account resolution for this scan (PRD FR-403). `account` is
-- NULL for SIDs that could not be resolved; the SID stays visible.
CREATE TABLE owner_names (
    sid         TEXT PRIMARY KEY NOT NULL,
    account     TEXT,
    resolved_at INTEGER NOT NULL
);
"#,
    },
    Migration {
        version: 3,
        name: "trigram_name_search",
        // External-content FTS5 over `nodes(name, display_path)` so substring
        // search stops being a 2M-row LIKE scan (issue #19, ADR-003 revision
        // 2026-08-29). No triggers on purpose: the index is filled once at
        // finalize with `INSERT INTO nodes_fts(nodes_fts) VALUES('rebuild')`
        // (see `SCAN_DB_FTS_REBUILD`), which keeps the per-insert cost of a
        // scan at zero.
        //
        // `detail='column'` is the smallest level that still answers
        // column-qualified queries (`name:"rep"`); `detail='none'` rejects
        // both column filters and phrases, and without a column filter a name
        // search would take every row under a directory containing the term
        // as a candidate. Phrases are still unavailable at this level, so the
        // query service sends the term's trigrams AND-ed together
        // (`query::sqlite::fts_query`).
        //
        // `fts_ready` is a separate flag from `aggregates_ready` because a
        // database finalized at schema 2 and migrated here has
        // `aggregates_ready = 1` and an *empty* `nodes_fts`; routing its
        // searches through the index would return nothing. Until such a scan
        // is finalized again, searches keep using LIKE.
        sql: r#"
CREATE VIRTUAL TABLE nodes_fts USING fts5(
    name, display_path,
    content='nodes', content_rowid='id',
    tokenize='trigram', detail='column'
);

ALTER TABLE scan_metadata ADD COLUMN fts_ready INTEGER NOT NULL DEFAULT 0;
"#,
    },
];

/// Fills `nodes_fts` from the `nodes` content table. Run once at finalize.
pub const SCAN_DB_FTS_REBUILD: &str = "INSERT INTO nodes_fts(nodes_fts) VALUES('rebuild')";

/// Secondary indexes created once at finalize (sorted bulk build is far cheaper
/// than maintaining them during 2M random inserts: 131k → 37k rows/s measured).
/// All are partial on files and *covering* for their aggregate, because SQLite
/// otherwise picks a non-covering partial index and pays a table lookup per
/// row (measured 3.0 s vs 0.28 s for the age breakdown on 2M rows).
///
/// The query service references these names with `INDEXED BY` for root-scope
/// aggregates once `scan_metadata.aggregates_ready = 1`.
pub const SCAN_DB_SECONDARY_INDEXES: &[(&str, &str)] = &[
    (
        "idx_nodes_file_size",
        "CREATE INDEX IF NOT EXISTS idx_nodes_file_size ON nodes(logical_size DESC) WHERE object_type <> 1",
    ),
    (
        "idx_nodes_extension",
        "CREATE INDEX IF NOT EXISTS idx_nodes_extension ON nodes(extension, logical_size, allocated_size) WHERE object_type <> 1",
    ),
    (
        "idx_nodes_modified",
        "CREATE INDEX IF NOT EXISTS idx_nodes_modified ON nodes(modified_at, logical_size, allocated_size) WHERE object_type <> 1",
    ),
    (
        "idx_nodes_owner",
        "CREATE INDEX IF NOT EXISTS idx_nodes_owner ON nodes(owner_sid, modified_at, logical_size, allocated_size) WHERE object_type <> 1",
    ),
    (
        "idx_nodes_hardlink",
        "CREATE INDEX IF NOT EXISTS idx_nodes_hardlink ON nodes(file_identity, logical_size, allocated_size) WHERE hard_link_count > 1",
    ),
    (
        // Covers the subtree CTE every scoped query starts with. Without it
        // the recursion has to read the table row of all 2M children just to
        // test `object_type`: 3.25 s vs 0.047 s for the whole tree of the 2M
        // fixture (docs/adr/ADR-003).
        "idx_nodes_dir_parent",
        "CREATE INDEX IF NOT EXISTS idx_nodes_dir_parent ON nodes(parent_id) WHERE object_type = 1",
    ),
];

/// Newest schema version this build understands.
pub fn latest_scan_db_version() -> i64 {
    SCAN_DB_MIGRATIONS.last().map(|m| m.version).unwrap_or(0)
}

/// Handle to one scan database.
pub struct ScanDb {
    conn: Connection,
    path: PathBuf,
    read_only: bool,
}

impl std::fmt::Debug for ScanDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanDb")
            .field("path", &self.path)
            .field("read_only", &self.read_only)
            .finish()
    }
}

/// Values needed to create a fresh scan database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewScan {
    pub scan_id: ScanId,
    pub root_display_path: String,
    pub root_internal_path: String,
    pub target_kind: TargetKind,
    pub profile: ScanProfile,
    /// Unix milliseconds.
    pub started_at: i64,
    pub filesystem_type: Option<String>,
    pub volume_identity: Option<String>,
}

impl ScanDb {
    /// Create a brand-new scan database at `path`. Fails if the file exists so
    /// two scans can never share a database by accident.
    pub fn create(path: impl AsRef<Path>, scan: &NewScan) -> AppResult<Self> {
        let path = path.as_ref();
        if path.exists() {
            return Err(AppError::database(
                "SCAN_DB_EXISTS",
                "A database for this scan already exists",
            )
            .with_path(path.to_string_lossy().into_owned()));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AppError::from(e).with_path(parent.to_string_lossy().into_owned()))?;
        }
        let mut conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| db_error(e, path))?;
        apply_pragmas(&conn, false)?;
        apply_migrations(&mut conn, SCAN_DB_MIGRATIONS)?;
        conn.execute(
            "INSERT INTO scan_metadata (
                scan_id, root_display_path, root_internal_path, target_kind, profile,
                started_at, state, filesystem_type, volume_identity
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                scan.scan_id.as_str(),
                scan.root_display_path,
                scan.root_internal_path,
                enum_to_text(&scan.target_kind)?,
                enum_to_text(&scan.profile)?,
                scan.started_at,
                enum_to_text(&ScanState::Queued)?,
                scan.filesystem_type,
                scan.volume_identity,
            ],
        )?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
            read_only: false,
        })
    }

    /// Open an existing scan database read/write, applying pending
    /// migrations. The core tables are checked before any migration
    /// statement runs, because import opens hostile staged copies through
    /// this path.
    pub fn open(path: impl AsRef<Path>) -> AppResult<Self> {
        let path = path.as_ref();
        let mut conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| db_error(e, path))?;
        apply_pragmas(&conn, false)?;
        check_not_newer(&conn, path)?;
        check_core_tables(&conn, path)?;
        apply_migrations(&mut conn, SCAN_DB_MIGRATIONS)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
            read_only: false,
        })
    }

    /// Open read-only. Never migrates; rejects databases written by a newer
    /// build or that are missing the base schema (imports use this path first).
    pub fn open_read_only(path: impl AsRef<Path>) -> AppResult<Self> {
        let path = path.as_ref();
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| db_error(e, path))?;
        apply_pragmas(&conn, true)?;
        check_not_newer(&conn, path)?;
        let version = current_version(&conn)?;
        if version < 1 {
            return Err(AppError::database(
                "SCAN_DB_SCHEMA_MISSING",
                "The scan database has no schema",
            )
            .with_path(path.to_string_lossy().into_owned()));
        }
        if version < latest_scan_db_version() {
            // Read-only handles never migrate; callers must open read/write
            // once (recovery/import do) before serving queries.
            return Err(AppError::database(
                "SCAN_DB_SCHEMA_OUTDATED",
                format!(
                    "The scan database uses schema version {version}; open it read/write to migrate to {}",
                    latest_scan_db_version()
                ),
            )
            .with_path(path.to_string_lossy().into_owned()));
        }
        check_core_tables(&conn, path)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
            read_only: true,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn schema_version(&self) -> AppResult<i64> {
        current_version(&self.conn)
    }

    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Read the `scan_metadata` row.
    pub fn metadata(&self) -> AppResult<ScanMetadata> {
        read_metadata(&self.conn)
    }
}

pub(crate) fn read_metadata(conn: &Connection) -> AppResult<ScanMetadata> {
    // Cached: `SqliteQueryService::with_db` reads metadata before *every*
    // query, so re-preparing these 23 columns each time is pure overhead on
    // the hot path.
    let row = conn
        .prepare_cached(
            "SELECT scan_id, root_display_path, root_internal_path, target_kind, profile,
                    started_at, completed_at, state, filesystem_type, volume_identity,
                    logical_bytes, allocated_bytes, file_count, folder_count, error_count,
                    aggregates_ready, allocated_unknown_count, owner_state, link_entries,
                    link_unresolved_entries, link_extra_entries, link_extra_logical_bytes,
                    link_extra_allocated_bytes, fts_ready
             FROM scan_metadata LIMIT 1",
        )?
        .query_row([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, i64>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, Option<String>>(8)?,
                r.get::<_, Option<String>>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, i64>(11)?,
                r.get::<_, i64>(12)?,
                r.get::<_, i64>(13)?,
                r.get::<_, i64>(14)?,
                r.get::<_, i64>(15)?,
                r.get::<_, i64>(16)?,
                r.get::<_, String>(17)?,
                [
                    r.get::<_, i64>(18)?,
                    r.get::<_, i64>(19)?,
                    r.get::<_, i64>(20)?,
                    r.get::<_, i64>(21)?,
                    r.get::<_, i64>(22)?,
                ],
                r.get::<_, i64>(23)?,
            ))
        })
        .optional()?
        .ok_or_else(|| {
            AppError::database(
                "SCAN_METADATA_MISSING",
                "The scan database has no metadata row",
            )
        })?;
    Ok(ScanMetadata {
        scan_id: ScanId::new(row.0),
        root_display_path: row.1,
        root_internal_path: row.2,
        target_kind: enum_from_text(&row.3)?,
        profile: enum_from_text(&row.4)?,
        started_at: row.5,
        completed_at: row.6,
        state: enum_from_text(&row.7)?,
        filesystem_type: row.8,
        volume_identity: row.9,
        logical_bytes: u64_from_db(row.10),
        allocated_bytes: u64_from_db(row.11),
        file_count: u64_from_db(row.12),
        folder_count: u64_from_db(row.13),
        error_count: u64_from_db(row.14),
        aggregates_ready: row.15 != 0,
        allocated_unknown_count: u64_from_db(row.16),
        owner_state: enum_from_text(&row.17)?,
        hard_links: HardLinkStats {
            link_entries: u64_from_db(row.18[0]),
            unresolved_entries: u64_from_db(row.18[1]),
            extra_entries: u64_from_db(row.18[2]),
            extra_logical_bytes: u64_from_db(row.18[3]),
            extra_allocated_bytes: u64_from_db(row.18[4]),
        },
        fts_ready: row.19 != 0,
    })
}

fn apply_pragmas(conn: &Connection, read_only: bool) -> AppResult<()> {
    // A scan database is not always ours. `.omniscan` import opens a file that
    // arrived from outside the machine (ADR-012), and SQLite's own guidance for
    // that case is that the *schema* of an untrusted file is attacker-supplied
    // data: a view or trigger stored in it runs with the application's
    // privileges the first time a statement touches the object it hangs off.
    // `trusted_schema=OFF` is the documented switch that stops schema-resident
    // objects from invoking anything not marked innocuous, and it costs nothing
    // here because our own schema is plain tables and indexes -- no views, no
    // triggers, no expression indexes over application functions. The one
    // virtual table (`nodes_fts`, schema 3) is FTS5, which SQLite marks
    // `SQLITE_VTAB_INNOCUOUS`, so it opens and answers `MATCH` under this
    // pragma; `fts5_virtual_table_opens_with_trusted_schema_off` proves it.
    //
    // This is a second lock on a door `check_core_tables` already bolts (it
    // rejects a file that defines `nodes` or `scan_meta` as a view). That check
    // names the objects it knows about; this one covers the schema entries it
    // does not.
    conn.pragma_update(None, "trusted_schema", false)?;
    if !read_only {
        // WAL lets the UI read a scan while its writer commits batches.
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
    }
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    // Negative = KiB. 64 MiB page cache keeps rollups and sorts off disk.
    conn.pragma_update(None, "cache_size", -65_536)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(())
}

fn check_not_newer(conn: &Connection, path: &Path) -> AppResult<()> {
    let version = current_version(conn)?;
    let latest = latest_scan_db_version();
    if version > latest {
        return Err(AppError::database(
            "SCAN_DB_SCHEMA_TOO_NEW",
            format!("The scan database uses schema version {version}; this build supports up to {latest}"),
        )
        .with_path(path.to_string_lossy().into_owned()));
    }
    Ok(())
}

/// Names every query relies on. They must be real tables: a crafted (imported)
/// database could otherwise present them as views carrying arbitrary SQL.
const CORE_TABLES: [&str; 4] = ["scan_metadata", "nodes", "scan_errors", "directory_stats"];

fn check_core_tables(conn: &Connection, path: &Path) -> AppResult<()> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master
         WHERE type = 'table' AND name IN (?1, ?2, ?3, ?4)",
        rusqlite::params![
            CORE_TABLES[0],
            CORE_TABLES[1],
            CORE_TABLES[2],
            CORE_TABLES[3]
        ],
        |r| r.get(0),
    )?;
    if count != CORE_TABLES.len() as i64 {
        return Err(AppError::database(
            "SCAN_DB_SCHEMA_INVALID",
            "The scan database is missing core tables or defines them as views",
        )
        .with_path(path.to_string_lossy().into_owned()));
    }
    Ok(())
}

fn db_error(err: rusqlite::Error, path: &Path) -> AppError {
    let mut app = AppError::from(err).with_path(path.to_string_lossy().into_owned());
    if !path.exists() {
        app.code = "SCAN_DB_NOT_FOUND".into();
        app.message = "The scan database does not exist".into();
    }
    app
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    pub(crate) fn new_scan(id: &str) -> NewScan {
        NewScan {
            scan_id: ScanId::new(id),
            root_display_path: "D:\\Data".into(),
            root_internal_path: "\\\\?\\D:\\Data".into(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Standard,
            started_at: 1_700_000_000_000,
            filesystem_type: Some("NTFS".into()),
            volume_identity: None,
        }
    }

    #[test]
    fn create_open_and_read_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("scans").join("s1.db");
        let db = ScanDb::create(&path, &new_scan("s1")).unwrap();
        assert_eq!(db.schema_version().unwrap(), latest_scan_db_version());
        let meta = db.metadata().unwrap();
        assert_eq!(meta.scan_id.as_str(), "s1");
        assert_eq!(meta.state, ScanState::Queued);
        assert_eq!(meta.profile, ScanProfile::Standard);
        assert!(meta.is_partial());
        drop(db);

        assert_eq!(
            ScanDb::create(&path, &new_scan("s1")).unwrap_err().code,
            "SCAN_DB_EXISTS"
        );
        let ro = ScanDb::open_read_only(&path).unwrap();
        assert!(ro.is_read_only());
        assert_eq!(ro.metadata().unwrap().root_display_path, "D:\\Data");
        let rw = ScanDb::open(&path).unwrap();
        assert!(!rw.is_read_only());
    }

    #[test]
    fn missing_and_too_new_databases_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("nope.db");
        assert_eq!(
            ScanDb::open_read_only(&missing).unwrap_err().code,
            "SCAN_DB_NOT_FOUND"
        );

        let newer = tmp.path().join("newer.db");
        {
            let conn = Connection::open(&newer).unwrap();
            conn.pragma_update(None, "user_version", 999).unwrap();
        }
        assert_eq!(
            ScanDb::open_read_only(&newer).unwrap_err().code,
            "SCAN_DB_SCHEMA_TOO_NEW"
        );
        assert_eq!(
            ScanDb::open(&newer).unwrap_err().code,
            "SCAN_DB_SCHEMA_TOO_NEW"
        );

        // Same version, but `nodes` is a view: rejected before any query runs.
        let crafted = tmp.path().join("crafted.db");
        {
            let conn = Connection::open(&crafted).unwrap();
            conn.execute_batch(
                "CREATE TABLE scan_metadata (scan_id TEXT);
                 CREATE TABLE scan_errors (id INTEGER);
                 CREATE TABLE directory_stats (node_id INTEGER);
                 CREATE VIEW nodes AS SELECT 1 AS id;",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", latest_scan_db_version())
                .unwrap();
        }
        assert_eq!(
            ScanDb::open_read_only(&crafted).unwrap_err().code,
            "SCAN_DB_SCHEMA_INVALID"
        );
        // Older-but-valid schema: read-only handles never migrate.
        let outdated = tmp.path().join("outdated.db");
        {
            let conn = Connection::open(&outdated).unwrap();
            conn.execute_batch(SCAN_DB_MIGRATIONS[0].sql).unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        assert_eq!(
            ScanDb::open_read_only(&outdated).unwrap_err().code,
            "SCAN_DB_SCHEMA_OUTDATED"
        );
        // Read/write open migrates it forward.
        assert_eq!(
            ScanDb::open(&outdated).unwrap().schema_version().unwrap(),
            latest_scan_db_version()
        );

        let empty = tmp.path().join("empty.db");
        drop(Connection::open(&empty).unwrap());
        assert_eq!(
            ScanDb::open_read_only(&empty).unwrap_err().code,
            "SCAN_DB_SCHEMA_MISSING"
        );
    }

    /// A read/write open must validate the core tables BEFORE it migrates:
    /// the import path (`open_staged_at_current_schema`) opens a hostile
    /// staged copy this way, and the migration pass must never run against a
    /// schema that defines `nodes` as a view.
    #[test]
    fn open_rejects_a_core_table_view_before_any_migration_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("v1-view.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCAN_DB_MIGRATIONS[0].sql).unwrap();
            conn.execute_batch("DROP TABLE nodes; CREATE VIEW nodes AS SELECT 1 AS id;")
                .unwrap();
            conn.pragma_update(None, "user_version", 1).unwrap();
        }
        assert_eq!(
            ScanDb::open(&path).unwrap_err().code,
            "SCAN_DB_SCHEMA_INVALID"
        );
        let conn = Connection::open(&path).unwrap();
        assert_eq!(
            current_version(&conn).unwrap(),
            1,
            "no migration may have run"
        );
        let migrated_objects: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('owner_names', 'nodes_fts')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(migrated_objects, 0, "migration 2/3 objects must not exist");
    }

    fn insert_node(conn: &Connection, id: i64, name: &str) {
        conn.execute(
            "INSERT INTO nodes (id, parent_id, depth, name, display_path, object_type)
             VALUES (?1, NULL, 0, ?2, ?3, 2)",
            rusqlite::params![id, name, format!("D:\\Data\\{name}")],
        )
        .unwrap();
    }

    fn fts_matches(conn: &Connection, query: &str) -> Vec<i64> {
        let mut stmt = conn
            .prepare("SELECT rowid FROM nodes_fts WHERE nodes_fts MATCH ?1 ORDER BY rowid")
            .unwrap();
        stmt.query_map([query], |r| r.get(0))
            .unwrap()
            .collect::<Result<Vec<i64>, _>>()
            .unwrap()
    }

    /// `apply_pragmas` sets `trusted_schema = OFF` on every handle (imported
    /// files are untrusted). FTS5 is on SQLite's innocuous list, so the
    /// virtual table must still open, rebuild and answer `MATCH` under it.
    #[test]
    fn fts5_virtual_table_opens_with_trusted_schema_off() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fts.db");
        let db = ScanDb::create(&path, &new_scan("fts")).unwrap();
        let trusted: i64 = db
            .connection()
            .query_row("PRAGMA trusted_schema", [], |r| r.get(0))
            .unwrap();
        assert_eq!(trusted, 0, "the pragma the test is about must be in force");

        insert_node(db.connection(), 1, "Quarterly Report.xlsx");
        insert_node(db.connection(), 2, "notes.txt");
        // Nothing is indexed until finalize rebuilds the table: no triggers.
        assert!(fts_matches(db.connection(), "name:\"rep\" AND name:\"ort\"").is_empty());
        db.connection().execute_batch(SCAN_DB_FTS_REBUILD).unwrap();
        assert_eq!(
            fts_matches(db.connection(), "name:\"rep\" AND name:\"ort\""),
            vec![1]
        );
        drop(db);

        // Same under a read-only handle, which is what the query service uses.
        let ro = ScanDb::open_read_only(&path).unwrap();
        assert_eq!(fts_matches(ro.connection(), "name:\"REP\""), vec![1]);
        assert_eq!(
            fts_matches(
                ro.connection(),
                "display_path:\"a\\n\" AND display_path:\"tes\""
            ),
            vec![2]
        );
    }

    /// Roll a current database back to the schema 2 shape so the v2 -> v3
    /// migration can be exercised against a real, finalized-looking file.
    fn downgrade_to_schema_2(path: &Path) {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "DROP TABLE nodes_fts;
             ALTER TABLE scan_metadata DROP COLUMN fts_ready;",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 2).unwrap();
    }

    #[test]
    fn a_schema_2_database_migrates_to_an_empty_index_that_is_not_ready() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("v2.db");
        let db = ScanDb::create(&path, &new_scan("v2")).unwrap();
        insert_node(db.connection(), 1, "report.pdf");
        // Pretend finalize ran at schema 2: aggregates are ready, but the
        // trigram index does not exist in that schema at all.
        db.connection()
            .execute("UPDATE scan_metadata SET aggregates_ready = 1", [])
            .unwrap();
        drop(db);
        downgrade_to_schema_2(&path);

        assert_eq!(
            ScanDb::open_read_only(&path).unwrap_err().code,
            "SCAN_DB_SCHEMA_OUTDATED"
        );
        let rw = ScanDb::open(&path).unwrap();
        assert_eq!(rw.schema_version().unwrap(), 3);
        let meta = rw.metadata().unwrap();
        assert!(meta.aggregates_ready, "the migration keeps the old flag");
        assert!(
            !meta.fts_ready,
            "an empty index must not be advertised as ready, or searches would return nothing"
        );
        assert!(
            fts_matches(rw.connection(), "name:\"rep\"").is_empty(),
            "migration creates the table but does not fill it; finalize does"
        );
    }
}
