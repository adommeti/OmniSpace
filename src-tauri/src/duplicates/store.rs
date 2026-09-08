//! The per-run duplicate database (`duplicates/{run-id}.db`, ADR-009).
//!
//! A run spans several scans, so its results cannot live in any one scan
//! database, and they are far too bulky for the catalog. Each run therefore
//! gets its own file: staged state (`candidates`) while it works, confirmed
//! `groups`/`group_files` and recorded `failures` when it finishes. Deleting a
//! run is a row plus a file.
//!
//! Nothing here reads file contents; it only stores the hashes the engine
//! produced. All SQL is parameterized.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};

use crate::db::migrations::{apply_migrations, current_version, Migration};
use crate::domain::{
    DuplicateFailureKind, DuplicateProgress, DuplicateRunId, DuplicateRunState, NodeId, ScanId,
};
use crate::error::{AppError, AppResult};
use crate::query::{Page, PageRequest};

use super::api::{DuplicateFailureEntry, DuplicateFileEntry, DuplicateGroupEntry};
use super::config::DuplicateRunConfig;

/// Versioned schema for a per-run database. Append only.
pub const DUPLICATE_DB_MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "duplicate_run_core",
    sql: r#"
CREATE TABLE run_metadata (
    run_id            TEXT PRIMARY KEY NOT NULL,
    min_size_bytes    INTEGER NOT NULL,
    fingerprint       INTEGER NOT NULL,
    verify_bytes      INTEGER NOT NULL,
    algorithm         TEXT NOT NULL,
    algorithm_version INTEGER NOT NULL,
    started_at        INTEGER NOT NULL,
    completed_at      INTEGER,
    state             TEXT NOT NULL
);

-- The scopes the run covered, captured at start: a scan deleted afterwards
-- must not make the stored result unreadable.
CREATE TABLE run_scopes (
    id           INTEGER PRIMARY KEY,
    scan_id      TEXT NOT NULL,
    node_id      INTEGER,
    display_path TEXT NOT NULL,
    network      INTEGER NOT NULL DEFAULT 0
);

-- Stage A working set: how many files each logical size has across all scopes.
-- Aggregated in SQLite rather than in a map so a 2M-file run stays bounded.
CREATE TABLE size_counts (
    size       INTEGER PRIMARY KEY NOT NULL,
    file_count INTEGER NOT NULL
);

-- One row per file that shares its size with at least one other file.
-- `status`: pending | hashed | excluded | failed.
CREATE TABLE candidates (
    id            INTEGER PRIMARY KEY,
    scan_id       TEXT NOT NULL,
    node_id       INTEGER NOT NULL,
    size          INTEGER NOT NULL,
    display_path  TEXT NOT NULL,
    internal_path TEXT NOT NULL,
    modified_at   INTEGER,
    owner_sid     TEXT,
    -- Volume-scoped file identity, when the scan collected one. Two candidates
    -- sharing it are hard links to the same bytes, so only one of them counts
    -- toward recoverable space.
    identity_key  TEXT,
    network       INTEGER NOT NULL DEFAULT 0,
    fingerprint   TEXT,
    content_hash  TEXT,
    status        TEXT NOT NULL DEFAULT 'pending'
);
CREATE INDEX idx_candidates_status_size ON candidates(status, size);
CREATE INDEX idx_candidates_hash        ON candidates(size, content_hash) WHERE content_hash IS NOT NULL;

CREATE TABLE groups (
    id              INTEGER PRIMARY KEY,
    content_hash    TEXT NOT NULL,
    size            INTEGER NOT NULL,
    member_count    INTEGER NOT NULL,
    total_bytes     INTEGER NOT NULL,
    redundant_bytes INTEGER NOT NULL,
    verified        INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX idx_groups_identity  ON groups(size, content_hash);
CREATE INDEX        idx_groups_redundant ON groups(redundant_bytes DESC, id);

CREATE TABLE group_files (
    id           INTEGER PRIMARY KEY,
    group_id     INTEGER NOT NULL,
    scan_id      TEXT NOT NULL,
    node_id      INTEGER NOT NULL,
    display_path TEXT NOT NULL,
    size         INTEGER NOT NULL,
    modified_at  INTEGER,
    owner_sid    TEXT
);
CREATE INDEX idx_group_files_group ON group_files(group_id, display_path);

-- Candidates that never reached a group. Preserved, never silently skipped.
CREATE TABLE failures (
    id           INTEGER PRIMARY KEY,
    scan_id      TEXT NOT NULL,
    node_id      INTEGER,
    display_path TEXT NOT NULL,
    kind         TEXT NOT NULL,
    os_code      INTEGER,
    message      TEXT NOT NULL
);

CREATE TABLE counters (
    id              INTEGER PRIMARY KEY CHECK (id = 1),
    candidate_files INTEGER NOT NULL DEFAULT 0,
    candidate_bytes INTEGER NOT NULL DEFAULT 0,
    hashed_files    INTEGER NOT NULL DEFAULT 0,
    bytes_read      INTEGER NOT NULL DEFAULT 0,
    failure_count   INTEGER NOT NULL DEFAULT 0,
    group_count     INTEGER NOT NULL DEFAULT 0,
    duplicate_files INTEGER NOT NULL DEFAULT 0,
    redundant_bytes INTEGER NOT NULL DEFAULT 0
);
INSERT INTO counters (id) VALUES (1);
"#,
}];

pub fn latest_duplicate_db_version() -> i64 {
    DUPLICATE_DB_MIGRATIONS
        .last()
        .map(|m| m.version)
        .unwrap_or(0)
}

/// A scope as captured at run start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeRow {
    pub scan_id: ScanId,
    pub node_id: Option<NodeId>,
    pub display_path: String,
    pub network: bool,
}

/// A file that survived stage A.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateRow {
    pub scan_id: ScanId,
    pub node_id: NodeId,
    pub size: u64,
    pub display_path: String,
    /// Long-path-safe form actually opened by the hasher.
    pub internal_path: String,
    pub modified_at: Option<i64>,
    pub owner_sid: Option<String>,
    /// `volume:hex(file_identity)` when known; `None` when the scan did not
    /// collect identities.
    pub identity_key: Option<String>,
    pub network: bool,
}

/// One unit of hashing work handed to a reader thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashTask {
    pub candidate_id: i64,
    pub scan_id: ScanId,
    pub node_id: NodeId,
    pub size: u64,
    pub display_path: String,
    pub internal_path: String,
    pub modified_at: Option<i64>,
    pub network: bool,
}

/// A size class still in play, with how many candidates it holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SizeClass {
    pub size: u64,
    pub members: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureRow {
    pub scan_id: ScanId,
    pub node_id: Option<NodeId>,
    pub display_path: String,
    pub kind: DuplicateFailureKind,
    pub os_code: Option<i32>,
    pub message: String,
}

pub struct DuplicateRunDb {
    conn: Connection,
    path: PathBuf,
}

impl std::fmt::Debug for DuplicateRunDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DuplicateRunDb")
            .field("path", &self.path)
            .finish()
    }
}

impl DuplicateRunDb {
    /// Create a brand-new run database. Fails if the file exists so two runs
    /// can never share one.
    pub fn create(
        path: impl AsRef<Path>,
        run_id: &DuplicateRunId,
        config: &DuplicateRunConfig,
        scopes: &[ScopeRow],
        started_at: i64,
    ) -> AppResult<Self> {
        let path = path.as_ref();
        if path.exists() {
            return Err(AppError::database(
                "DUPLICATE_DB_EXISTS",
                "A database for this duplicate run already exists",
            )
            .with_path(path.to_string_lossy().into_owned()));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| AppError::from(e).with_path(parent.to_string_lossy().into_owned()))?;
        }
        let mut conn = open_conn(path, false)?;
        apply_migrations(&mut conn, DUPLICATE_DB_MIGRATIONS)?;
        conn.execute(
            "INSERT INTO run_metadata (
                run_id, min_size_bytes, fingerprint, verify_bytes, algorithm,
                algorithm_version, started_at, state
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                run_id.as_str(),
                to_db(config.min_size_bytes),
                config.fingerprint as i64,
                config.verify_bytes as i64,
                super::config::HASH_ALGORITHM,
                super::config::HASH_ALGORITHM_VERSION,
                started_at,
                state_text(DuplicateRunState::Running)?,
            ],
        )?;
        {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "INSERT INTO run_scopes (scan_id, node_id, display_path, network)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                for scope in scopes {
                    stmt.execute(params![
                        scope.scan_id.as_str(),
                        scope.node_id.map(|n| n.0),
                        scope.display_path,
                        scope.network as i64,
                    ])?;
                }
            }
            tx.commit()?;
        }
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Open an existing run database read/write.
    pub fn open(path: impl AsRef<Path>) -> AppResult<Self> {
        let path = path.as_ref();
        let mut conn = open_conn(path, false)?;
        check_not_newer(&conn, path)?;
        apply_migrations(&mut conn, DUPLICATE_DB_MIGRATIONS)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// Open read-only for the UI/AI read path.
    pub fn open_read_only(path: impl AsRef<Path>) -> AppResult<Self> {
        let path = path.as_ref();
        if !path.is_file() {
            return Err(AppError::database(
                "DUPLICATE_DB_MISSING",
                "The results database for this run is missing",
            )
            .with_path(path.to_string_lossy().into_owned()));
        }
        let conn = open_conn(path, true)?;
        check_not_newer(&conn, path)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn schema_version(&self) -> AppResult<i64> {
        current_version(&self.conn)
    }

    pub fn finish(&self, state: DuplicateRunState, completed_at: Option<i64>) -> AppResult<()> {
        self.conn.execute(
            "UPDATE run_metadata SET state = ?1, completed_at = ?2",
            params![state_text(state)?, completed_at],
        )?;
        Ok(())
    }

    // ----- stage A ---------------------------------------------------------

    /// Merge one scope's `size -> count` histogram into the run.
    pub fn add_size_counts(&mut self, rows: &[(u64, u64)]) -> AppResult<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO size_counts (size, file_count) VALUES (?1, ?2)
                 ON CONFLICT(size) DO UPDATE SET file_count = file_count + excluded.file_count",
            )?;
            for (size, count) in rows {
                stmt.execute(params![to_db(*size), to_db(*count)])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Drop sizes only one file has: nothing to compare them against.
    pub fn prune_singleton_sizes(&self) -> AppResult<u64> {
        let n = self
            .conn
            .execute("DELETE FROM size_counts WHERE file_count < 2", [])?;
        Ok(n as u64)
    }

    /// Sizes still in play, keyset-paged so the caller never holds them all.
    pub fn colliding_sizes(&self, after: u64, limit: usize) -> AppResult<Vec<u64>> {
        let mut stmt = self
            .conn
            .prepare("SELECT size FROM size_counts WHERE size > ?1 ORDER BY size LIMIT ?2")?;
        let rows = stmt.query_map(params![to_db(after), limit as i64], |r| {
            Ok(from_db(r.get::<_, i64>(0)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn insert_candidates(&mut self, rows: &[CandidateRow]) -> AppResult<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO candidates (
                    scan_id, node_id, size, display_path, internal_path, modified_at,
                    owner_sid, identity_key, network
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for row in rows {
                stmt.execute(params![
                    row.scan_id.as_str(),
                    row.node_id.0,
                    to_db(row.size),
                    row.display_path,
                    row.internal_path,
                    row.modified_at,
                    row.owner_sid,
                    row.identity_key,
                    row.network as i64,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Candidates whose size ended up unique after all scopes were walked
    /// (a scope filter can leave a size class with a single member).
    pub fn prune_singleton_candidates(&self) -> AppResult<u64> {
        let n = self.conn.execute(
            "DELETE FROM candidates WHERE status = 'pending' AND size IN (
                SELECT size FROM candidates GROUP BY size HAVING COUNT(*) < 2
             )",
            [],
        )?;
        Ok(n as u64)
    }

    // ----- stages B/C ------------------------------------------------------

    /// Size classes with pending candidates, keyset-paged by size.
    pub fn pending_size_classes(&self, after: u64, limit: usize) -> AppResult<Vec<SizeClass>> {
        let mut stmt = self.conn.prepare(
            "SELECT size, COUNT(*) FROM candidates
             WHERE status = 'pending' AND size > ?1
             GROUP BY size ORDER BY size LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![to_db(after), limit as i64], |r| {
            Ok(SizeClass {
                size: from_db(r.get::<_, i64>(0)?),
                members: from_db(r.get::<_, i64>(1)?),
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Pending work, keyset-paged by candidate id so a batch is bounded.
    pub fn pending_tasks(&self, after_id: i64, limit: usize) -> AppResult<Vec<HashTask>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, scan_id, node_id, size, display_path, internal_path, modified_at, network
             FROM candidates WHERE status = 'pending' AND id > ?1 ORDER BY id LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![after_id, limit as i64], task_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Pending work inside one size class.
    pub fn pending_tasks_for_size(
        &self,
        size: u64,
        after_id: i64,
        limit: usize,
    ) -> AppResult<Vec<HashTask>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, scan_id, node_id, size, display_path, internal_path, modified_at, network
             FROM candidates WHERE status = 'pending' AND size = ?1 AND id > ?2
             ORDER BY id LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![to_db(size), after_id, limit as i64], task_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn set_fingerprints(&mut self, rows: &[(i64, String)]) -> AppResult<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare("UPDATE candidates SET fingerprint = ?2 WHERE id = ?1")?;
            for (id, fingerprint) in rows {
                stmt.execute(params![id, fingerprint])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_content_hashes(&mut self, rows: &[(i64, String)]) -> AppResult<()> {
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "UPDATE candidates SET content_hash = ?2, status = 'hashed' WHERE id = ?1",
            )?;
            for (id, hash) in rows {
                stmt.execute(params![id, hash])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Record failures and take their candidates out of play in one transaction.
    pub fn record_failures(&mut self, rows: &[(i64, FailureRow)]) -> AppResult<()> {
        let tx = self.conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO failures (scan_id, node_id, display_path, kind, os_code, message)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            let mut mark = tx.prepare("UPDATE candidates SET status = 'failed' WHERE id = ?1")?;
            for (candidate_id, row) in rows {
                insert.execute(params![
                    row.scan_id.as_str(),
                    row.node_id.map(|n| n.0),
                    row.display_path,
                    kind_text(row.kind)?,
                    row.os_code,
                    row.message,
                ])?;
                if *candidate_id > 0 {
                    mark.execute(params![candidate_id])?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Drop pending candidates whose fingerprint is unique in their size class:
    /// proven different without ever reading the whole file.
    pub fn exclude_unique_fingerprints(&self) -> AppResult<u64> {
        self.exclude_unique("fingerprint", "pending")
    }

    /// Drop hashed candidates whose content hash is unique in their size class.
    pub fn exclude_unique_hashes(&self) -> AppResult<u64> {
        self.exclude_unique("content_hash", "hashed")
    }

    fn exclude_unique(&self, column: &str, status: &str) -> AppResult<u64> {
        // Two steps on purpose: an UPDATE whose subquery counts the very rows
        // it is updating is exactly the kind of SQL that changes meaning with
        // the query plan.
        let sql = format!(
            "CREATE TEMP TABLE unique_keys AS
                SELECT size, {column} AS key FROM candidates
                WHERE status = '{status}' AND {column} IS NOT NULL
                GROUP BY size, {column} HAVING COUNT(*) = 1;
             UPDATE candidates SET status = 'excluded'
                WHERE status = '{status}' AND {column} IS NOT NULL
                  AND EXISTS (
                      SELECT 1 FROM unique_keys u
                      WHERE u.size = candidates.size AND u.key = candidates.{column}
                  );
             DROP TABLE unique_keys;"
        );
        self.conn.execute_batch(&sql)?;
        Ok(self.conn.changes())
    }

    /// Confirmed size/hash classes, keyset-paged, so stage D can walk them
    /// without holding every member in memory.
    pub fn confirmed_keys(
        &self,
        after: Option<(u64, &str)>,
        limit: usize,
    ) -> AppResult<Vec<(u64, String)>> {
        let (after_size, after_hash) = match after {
            Some((size, hash)) => (to_db(size), hash.to_string()),
            None => (-1, String::new()),
        };
        let mut stmt = self.conn.prepare(
            "SELECT size, content_hash FROM candidates
             WHERE status = 'hashed' AND content_hash IS NOT NULL
               AND (size > ?1 OR (size = ?1 AND content_hash > ?2))
             GROUP BY size, content_hash HAVING COUNT(*) > 1
             ORDER BY size, content_hash LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![after_size, after_hash, limit as i64], |r| {
            Ok((from_db(r.get::<_, i64>(0)?), r.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// One page of the members of a confirmed class, ordered by `id` so the
    /// first row of the first page is the comparison reference for stage D.
    ///
    /// Keyset-paged on `id` for the same reason `confirmed_keys` is: a hash
    /// class is as crowded as the filesystem makes it, and loading every member
    /// of it into one `Vec<HashTask>` — each carrying a display path and an
    /// internal path — was the one unbounded read left in the engine. Pass the
    /// previous page's last `candidate_id` as `after_id`; `None` starts.
    pub fn confirmed_members(
        &self,
        size: u64,
        hash: &str,
        after_id: Option<i64>,
        limit: usize,
    ) -> AppResult<Vec<HashTask>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, scan_id, node_id, size, display_path, internal_path, modified_at, network
             FROM candidates
             WHERE status = 'hashed' AND size = ?1 AND content_hash = ?2 AND id > ?3
             ORDER BY id LIMIT ?4",
        )?;
        let rows = stmt.query_map(
            params![
                to_db(size),
                hash,
                after_id.unwrap_or(i64::MIN),
                limit.max(1) as i64
            ],
            task_from_row,
        )?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    // ----- results ---------------------------------------------------------

    /// Materialise confirmed groups from the surviving hashed candidates.
    pub fn build_groups(&mut self, verified: bool) -> AppResult<()> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM group_files", [])?;
        tx.execute("DELETE FROM groups", [])?;
        tx.execute(
            "INSERT INTO groups (content_hash, size, member_count, total_bytes,
                                 redundant_bytes, verified)
             SELECT content_hash, size, COUNT(*), size * COUNT(*),
                    size * (COUNT(DISTINCT COALESCE(identity_key, 'u' || id)) - 1), ?1
             FROM candidates
             WHERE status = 'hashed' AND content_hash IS NOT NULL
             GROUP BY size, content_hash HAVING COUNT(*) > 1",
            params![verified as i64],
        )?;
        tx.execute(
            "INSERT INTO group_files (group_id, scan_id, node_id, display_path, size,
                                      modified_at, owner_sid)
             SELECT g.id, c.scan_id, c.node_id, c.display_path, c.size, c.modified_at,
                    c.owner_sid
             FROM candidates c
             JOIN groups g ON g.size = c.size AND g.content_hash = c.content_hash
             WHERE c.status = 'hashed'",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Recompute the stored counters from the tables themselves.
    pub fn refresh_result_counters(&self) -> AppResult<()> {
        self.conn.execute(
            "UPDATE counters SET
                group_count = (SELECT COUNT(*) FROM groups),
                duplicate_files = (SELECT COALESCE(SUM(member_count), 0) FROM groups),
                redundant_bytes = (SELECT COALESCE(SUM(redundant_bytes), 0) FROM groups),
                failure_count = (SELECT COUNT(*) FROM failures)
             WHERE id = 1",
            [],
        )?;
        Ok(())
    }

    pub fn counters(&self) -> AppResult<DuplicateProgress> {
        let progress = self.conn.query_row(
            "SELECT candidate_files, candidate_bytes, hashed_files, bytes_read, failure_count,
                    group_count, duplicate_files, redundant_bytes FROM counters WHERE id = 1",
            [],
            |r| {
                Ok(DuplicateProgress {
                    candidate_files: from_db(r.get::<_, i64>(0)?),
                    candidate_bytes: from_db(r.get::<_, i64>(1)?),
                    hashed_files: from_db(r.get::<_, i64>(2)?),
                    bytes_read: from_db(r.get::<_, i64>(3)?),
                    failure_count: from_db(r.get::<_, i64>(4)?),
                    group_count: from_db(r.get::<_, i64>(5)?),
                    duplicate_files: from_db(r.get::<_, i64>(6)?),
                    redundant_bytes: from_db(r.get::<_, i64>(7)?),
                })
            },
        )?;
        Ok(progress)
    }

    pub fn set_counters(&self, progress: &DuplicateProgress) -> AppResult<()> {
        self.conn.execute(
            "UPDATE counters SET candidate_files = ?1, candidate_bytes = ?2, hashed_files = ?3,
                bytes_read = ?4, failure_count = ?5, group_count = ?6, duplicate_files = ?7,
                redundant_bytes = ?8 WHERE id = 1",
            params![
                to_db(progress.candidate_files),
                to_db(progress.candidate_bytes),
                to_db(progress.hashed_files),
                to_db(progress.bytes_read),
                to_db(progress.failure_count),
                to_db(progress.group_count),
                to_db(progress.duplicate_files),
                to_db(progress.redundant_bytes),
            ],
        )?;
        Ok(())
    }

    /// Groups by recoverable bytes, largest first. Always paged.
    pub fn list_groups(&self, page: PageRequest) -> AppResult<Page<DuplicateGroupEntry>> {
        let page = page.clamped();
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM groups", [], |r| r.get(0))?;
        let mut stmt = self.conn.prepare(
            "SELECT id, content_hash, size, member_count, total_bytes, redundant_bytes, verified
             FROM groups ORDER BY redundant_bytes DESC, id LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![page.limit as i64, page.offset as i64], |r| {
            Ok(DuplicateGroupEntry {
                group_id: r.get(0)?,
                content_hash: r.get(1)?,
                size: from_db(r.get::<_, i64>(2)?),
                member_count: from_db(r.get::<_, i64>(3)?),
                total_bytes: from_db(r.get::<_, i64>(4)?),
                redundant_bytes: from_db(r.get::<_, i64>(5)?),
                verified: r.get::<_, i64>(6)? != 0,
            })
        })?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(Page {
            items,
            offset: page.offset,
            total: Some(from_db(total)),
            partial: false,
        })
    }

    pub fn list_group_files(
        &self,
        group_id: i64,
        page: PageRequest,
    ) -> AppResult<Page<DuplicateFileEntry>> {
        let page = page.clamped();
        let total: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM group_files WHERE group_id = ?1",
            params![group_id],
            |r| r.get(0),
        )?;
        if total == 0 && !self.group_exists(group_id)? {
            return Err(group_not_found());
        }
        let mut stmt = self.conn.prepare(
            "SELECT group_id, scan_id, node_id, display_path, size, modified_at, owner_sid
             FROM group_files WHERE group_id = ?1 ORDER BY display_path, id LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt.query_map(
            params![group_id, page.limit as i64, page.offset as i64],
            |r| {
                Ok(DuplicateFileEntry {
                    group_id: r.get(0)?,
                    scan_id: ScanId::new(r.get::<_, String>(1)?),
                    node_id: NodeId(r.get(2)?),
                    display_path: r.get(3)?,
                    size: from_db(r.get::<_, i64>(4)?),
                    modified_at: r.get(5)?,
                    owner_sid: r.get(6)?,
                })
            },
        )?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(Page {
            items,
            offset: page.offset,
            total: Some(from_db(total)),
            partial: false,
        })
    }

    fn group_exists(&self, group_id: i64) -> AppResult<bool> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM groups WHERE id = ?1",
                params![group_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(found.is_some())
    }

    /// The group's true member count, straight from the `groups` row — the
    /// same number `list_groups` reports as `memberCount`, so a preview
    /// warning built from this agrees with what the UI already shows.
    pub fn group_member_count(&self, group_id: i64) -> AppResult<u64> {
        let count: Option<i64> = self
            .conn
            .query_row(
                "SELECT member_count FROM groups WHERE id = ?1",
                params![group_id],
                |r| r.get(0),
            )
            .optional()?;
        count.map(from_db).ok_or_else(group_not_found)
    }

    pub fn list_failures(&self, page: PageRequest) -> AppResult<Page<DuplicateFailureEntry>> {
        let page = page.clamped();
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM failures", [], |r| r.get(0))?;
        let mut stmt = self.conn.prepare(
            "SELECT scan_id, node_id, display_path, kind, os_code, message
             FROM failures ORDER BY id LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![page.limit as i64, page.offset as i64], |r| {
            let kind: String = r.get(3)?;
            Ok((
                kind,
                DuplicateFailureEntry {
                    scan_id: ScanId::new(r.get::<_, String>(0)?),
                    node_id: r.get::<_, Option<i64>>(1)?.map(NodeId),
                    display_path: r.get(2)?,
                    kind: DuplicateFailureKind::Inaccessible,
                    os_code: r.get(4)?,
                    message: r.get(5)?,
                },
            ))
        })?;
        let mut items = Vec::new();
        for row in rows {
            let (kind, mut entry) = row?;
            entry.kind = crate::db::codec::enum_from_text(&kind)?;
            items.push(entry);
        }
        Ok(Page {
            items,
            offset: page.offset,
            total: Some(from_db(total)),
            partial: false,
        })
    }

    /// Scopes as captured at run start.
    pub fn scopes(&self) -> AppResult<Vec<ScopeRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT scan_id, node_id, display_path, network FROM run_scopes ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ScopeRow {
                scan_id: ScanId::new(r.get::<_, String>(0)?),
                node_id: r.get::<_, Option<i64>>(1)?.map(NodeId),
                display_path: r.get(2)?,
                network: r.get::<_, i64>(3)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }
}

fn task_from_row(r: &Row<'_>) -> rusqlite::Result<HashTask> {
    Ok(HashTask {
        candidate_id: r.get(0)?,
        scan_id: ScanId::new(r.get::<_, String>(1)?),
        node_id: NodeId(r.get(2)?),
        size: from_db(r.get::<_, i64>(3)?),
        display_path: r.get(4)?,
        internal_path: r.get(5)?,
        modified_at: r.get(6)?,
        network: r.get::<_, i64>(7)? != 0,
    })
}

fn open_conn(path: &Path, read_only: bool) -> AppResult<Connection> {
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
    };
    let conn = Connection::open_with_flags(path, flags).map_err(|e| {
        AppError::database(
            "DUPLICATE_DB_OPEN_FAILED",
            "Could not open the run database",
        )
        .with_details(e.to_string())
        .with_path(path.to_string_lossy().into_owned())
    })?;
    if !read_only {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
    }
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.pragma_update(None, "cache_size", -32_768)?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(conn)
}

fn check_not_newer(conn: &Connection, path: &Path) -> AppResult<()> {
    let version = current_version(conn)?;
    let latest = latest_duplicate_db_version();
    if version > latest {
        return Err(AppError::database(
            "DUPLICATE_DB_SCHEMA_TOO_NEW",
            format!(
                "The run database uses schema version {version}; this build supports up to {latest}"
            ),
        )
        .with_path(path.to_string_lossy().into_owned()));
    }
    Ok(())
}

fn state_text(state: DuplicateRunState) -> AppResult<String> {
    crate::db::codec::enum_to_text(&state)
}

fn kind_text(kind: DuplicateFailureKind) -> AppResult<String> {
    crate::db::codec::enum_to_text(&kind)
}

fn group_not_found() -> AppError {
    AppError::validation(
        "DUPLICATE_GROUP_NOT_FOUND",
        "No such duplicate group in this run",
    )
}

fn to_db(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn from_db(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const SIZE: u64 = 4_096;
    const HASH: &str = "deadbeef";

    /// A run database holding `members` candidates that all share one size and
    /// one content hash — the crowded class stage D has to walk.
    fn hashed_class(dir: &Path, members: usize) -> DuplicateRunDb {
        let mut run = DuplicateRunDb::create(
            dir.join("run.db"),
            &DuplicateRunId::new("dup-test"),
            &DuplicateRunConfig::default(),
            &[],
            0,
        )
        .unwrap();
        let rows: Vec<CandidateRow> = (0..members)
            .map(|i| CandidateRow {
                scan_id: ScanId::new("s1"),
                node_id: NodeId(i as i64 + 1),
                size: SIZE,
                display_path: format!("D:\\Data\\f{i}.bin"),
                internal_path: format!("\\\\?\\D:\\Data\\f{i}.bin"),
                modified_at: Some(1_700_000_000_000),
                owner_sid: None,
                identity_key: None,
                network: false,
            })
            .collect();
        run.insert_candidates(&rows).unwrap();
        let ids: Vec<(i64, String)> = run
            .pending_tasks(0, members * 2)
            .unwrap()
            .into_iter()
            .map(|t| (t.candidate_id, HASH.to_string()))
            .collect();
        run.set_content_hashes(&ids).unwrap();
        run
    }

    /// Stage D pages a hash class instead of loading it whole; the pages must
    /// partition the class exactly — no member seen twice, none skipped.
    #[test]
    fn confirmed_members_pages_a_class_without_gaps_or_repeats() {
        let tmp = tempfile::tempdir().unwrap();
        let run = hashed_class(tmp.path(), 25);

        let mut seen: Vec<i64> = Vec::new();
        let mut after: Option<i64> = None;
        loop {
            let page = run.confirmed_members(SIZE, HASH, after, 10).unwrap();
            assert!(page.len() <= 10, "the page limit really bounds the read");
            let Some(last) = page.last() else { break };
            after = Some(last.candidate_id);
            seen.extend(page.iter().map(|m| m.candidate_id));
            if page.len() < 10 {
                break;
            }
        }
        assert_eq!(seen.len(), 25);
        let mut sorted = seen.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, seen, "ascending, no repeats");

        // The first row of the first page is the stage-D reference.
        let first = run.confirmed_members(SIZE, HASH, None, 10).unwrap();
        assert_eq!(first[0].candidate_id, seen[0]);
        assert_eq!(first[0].size, SIZE);
    }

    #[test]
    fn an_unknown_class_pages_to_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let run = hashed_class(tmp.path(), 3);
        assert!(run
            .confirmed_members(SIZE, "nope", None, 10)
            .unwrap()
            .is_empty());
        assert!(run.confirmed_members(1, HASH, None, 10).unwrap().is_empty());
    }

    #[test]
    fn group_member_count_reads_the_groups_row() {
        let tmp = tempfile::tempdir().unwrap();
        let mut run = hashed_class(tmp.path(), 3);
        run.build_groups(false).unwrap();
        let group_id = run
            .list_groups(PageRequest {
                offset: 0,
                limit: 10,
            })
            .unwrap()
            .items
            .first()
            .unwrap()
            .group_id;

        assert_eq!(run.group_member_count(group_id).unwrap(), 3);
        assert_eq!(
            run.group_member_count(group_id + 99).unwrap_err().code,
            "DUPLICATE_GROUP_NOT_FOUND"
        );
    }
}
