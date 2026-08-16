//! `catalog.db`: the lightweight index of scans, saved locations, non-secret
//! settings and recent imports (ARCHITECTURE.md §8). Never stores secrets.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::domain::{
    DuplicateProgress, DuplicateRunId, DuplicateRunState, ScanId, ScanMetadata, ScanPhase,
    ScanProfile, ScanSource, ScanState, TargetKind,
};
use crate::error::{AppError, AppResult};

use super::codec::{enum_from_text, enum_to_text, u64_from_db, u64_to_db};
use super::migrations::{apply_migrations, current_version, Migration};

/// Versioned catalog schema. Append only.
pub const CATALOG_MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "catalog_core",
        sql: r#"
CREATE TABLE scans (
    scan_id         TEXT PRIMARY KEY NOT NULL,
    display_name    TEXT NOT NULL,
    display_path    TEXT NOT NULL,
    target_kind     TEXT NOT NULL,
    profile         TEXT NOT NULL,
    source          TEXT NOT NULL,
    state           TEXT NOT NULL,
    started_at      INTEGER NOT NULL,
    completed_at    INTEGER,
    file_count      INTEGER NOT NULL DEFAULT 0,
    folder_count    INTEGER NOT NULL DEFAULT 0,
    logical_bytes   INTEGER NOT NULL DEFAULT 0,
    allocated_bytes INTEGER,
    error_count     INTEGER NOT NULL DEFAULT 0,
    -- Path of the scan database relative to the app data root, e.g. scans/<id>.db
    db_file         TEXT NOT NULL,
    failure_json    TEXT
);
CREATE INDEX idx_scans_started ON scans(started_at DESC);

CREATE TABLE saved_locations (
    location_id             TEXT PRIMARY KEY NOT NULL,
    display_name            TEXT NOT NULL,
    display_path            TEXT NOT NULL UNIQUE,
    target_kind             TEXT NOT NULL,
    pinned                  INTEGER NOT NULL DEFAULT 0,
    default_profile         TEXT NOT NULL,
    default_exclusions_json TEXT NOT NULL DEFAULT '[]',
    last_scanned_at         INTEGER,
    access                  TEXT NOT NULL DEFAULT 'unknown',
    created_at              INTEGER NOT NULL
);

-- Non-secret settings only. AI keys live in the OS secret store.
CREATE TABLE settings (
    key        TEXT PRIMARY KEY NOT NULL,
    value_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE recent_imports (
    id           INTEGER PRIMARY KEY,
    package_path TEXT NOT NULL,
    scan_id      TEXT,
    imported_at  INTEGER NOT NULL
);
"#,
    },
    // Lifecycle/recovery metadata: what the scan was doing and when it was
    // last alive, so a crash can be described instead of guessed (PRD §12).
    Migration {
        version: 2,
        name: "scan_lifecycle",
        sql: r#"
ALTER TABLE scans ADD COLUMN phase TEXT;
ALTER TABLE scans ADD COLUMN heartbeat_at INTEGER;
ALTER TABLE scans ADD COLUMN paused_ms INTEGER NOT NULL DEFAULT 0;
"#,
    },
    // Duplicate runs are cross-scan, so their index lives here rather than in
    // any one scan database; the groups themselves live in a per-run database
    // under `duplicates/` (ADR-009).
    Migration {
        version: 3,
        name: "duplicate_runs",
        sql: r#"
CREATE TABLE duplicate_runs (
    run_id          TEXT PRIMARY KEY NOT NULL,
    state           TEXT NOT NULL,
    started_at      INTEGER NOT NULL,
    completed_at    INTEGER,
    -- Denormalised scope list so the runs list needs no per-scan lookup, and
    -- still reads correctly after one of the scans is deleted.
    scope_summary   TEXT NOT NULL DEFAULT '',
    scope_count     INTEGER NOT NULL DEFAULT 0,
    min_size_bytes  INTEGER NOT NULL DEFAULT 0,
    verify_bytes    INTEGER NOT NULL DEFAULT 0,
    algorithm       TEXT NOT NULL DEFAULT '',
    candidate_files INTEGER NOT NULL DEFAULT 0,
    candidate_bytes INTEGER NOT NULL DEFAULT 0,
    hashed_files    INTEGER NOT NULL DEFAULT 0,
    bytes_read      INTEGER NOT NULL DEFAULT 0,
    failure_count   INTEGER NOT NULL DEFAULT 0,
    group_count     INTEGER NOT NULL DEFAULT 0,
    duplicate_files INTEGER NOT NULL DEFAULT 0,
    redundant_bytes INTEGER NOT NULL DEFAULT 0,
    -- Path of the run database relative to the app data root.
    db_file         TEXT NOT NULL,
    failure_json    TEXT
);
CREATE INDEX idx_duplicate_runs_started ON duplicate_runs(started_at DESC);
"#,
    },
];

/// A row of `scans`. Mirrors the frontend `ScanSummary` minus live progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogScan {
    pub scan_id: ScanId,
    pub display_name: String,
    pub display_path: String,
    pub target_kind: TargetKind,
    pub profile: ScanProfile,
    pub source: ScanSource,
    pub state: ScanState,
    /// Unix milliseconds.
    pub started_at: i64,
    pub completed_at: Option<i64>,
    pub file_count: u64,
    pub folder_count: u64,
    pub logical_bytes: u64,
    /// `None` when unavailable for the target (never substituted).
    pub allocated_bytes: Option<u64>,
    pub error_count: u64,
    /// Scan database path relative to the app data root.
    pub db_file: String,
    /// Phase the scan was last seen in (`None` once terminal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<ScanPhase>,
    /// Unix ms of the last lifecycle heartbeat; how far a crashed scan got.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<i64>,
    /// Total time the scan spent paused.
    #[serde(default)]
    pub paused_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<AppError>,
}

/// Throttled progress write for a live scan (`update_scan_lifecycle`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanLifecycle {
    pub state: ScanState,
    pub phase: Option<ScanPhase>,
    pub heartbeat_at: Option<i64>,
    pub paused_ms: u64,
    pub file_count: u64,
    pub folder_count: u64,
    pub logical_bytes: u64,
    pub error_count: u64,
}

impl CatalogScan {
    /// Copy the counters and state from a scan database's metadata row.
    pub fn apply_metadata(&mut self, meta: &ScanMetadata, allocated_available: bool) {
        self.state = meta.state;
        self.completed_at = meta.completed_at;
        self.file_count = meta.file_count;
        self.folder_count = meta.folder_count;
        self.logical_bytes = meta.logical_bytes;
        self.allocated_bytes = allocated_available.then_some(meta.allocated_bytes);
        self.error_count = meta.error_count;
    }
}

/// A row of `saved_locations` (PRD FR-103).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedLocationRow {
    pub location_id: String,
    pub display_name: String,
    pub display_path: String,
    pub target_kind: TargetKind,
    pub pinned: bool,
    pub default_profile: ScanProfile,
    pub default_exclusions: Vec<String>,
    pub last_scanned_at: Option<i64>,
    /// `available` | `unavailable` | `denied` | `unknown`; matches the TS `LocationAccess`.
    pub access: String,
    pub created_at: i64,
}

/// A row of `duplicate_runs`: the catalog-level index of one duplicate
/// analysis. Mirrors the frontend `DuplicateRun`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogDuplicateRun {
    pub run_id: DuplicateRunId,
    pub state: DuplicateRunState,
    /// Unix milliseconds.
    pub started_at: i64,
    pub completed_at: Option<i64>,
    /// Display paths of the scopes, joined for the runs list.
    pub scope_summary: String,
    pub scope_count: u64,
    pub min_size_bytes: u64,
    pub verify_bytes: bool,
    pub algorithm: String,
    #[serde(flatten)]
    pub progress: DuplicateProgress,
    /// Run database path relative to the app data root.
    pub db_file: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<AppError>,
}

pub struct CatalogDb {
    conn: Connection,
    path: PathBuf,
}

impl std::fmt::Debug for CatalogDb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CatalogDb")
            .field("path", &self.path)
            .finish()
    }
}

impl CatalogDb {
    /// Open (creating if needed) and migrate the catalog.
    pub fn open(path: impl AsRef<Path>) -> AppResult<Self> {
        let path = path.as_ref();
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
        .map_err(|e| AppError::from(e).with_path(path.to_string_lossy().into_owned()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version = current_version(&conn)?;
        let latest = CATALOG_MIGRATIONS.last().map(|m| m.version).unwrap_or(0);
        if version > latest {
            return Err(AppError::database(
                "CATALOG_SCHEMA_TOO_NEW",
                format!(
                    "catalog.db uses schema version {version}; this build supports up to {latest}"
                ),
            ));
        }
        apply_migrations(&mut conn, CATALOG_MIGRATIONS)?;
        Ok(Self {
            conn,
            path: path.to_path_buf(),
        })
    }

    /// In-memory catalog for tests and the mock backend.
    pub fn open_in_memory() -> AppResult<Self> {
        let mut conn = Connection::open_in_memory()?;
        apply_migrations(&mut conn, CATALOG_MIGRATIONS)?;
        Ok(Self {
            conn,
            path: PathBuf::from(":memory:"),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn schema_version(&self) -> AppResult<i64> {
        current_version(&self.conn)
    }

    // ----- scans -----------------------------------------------------------

    pub fn upsert_scan(&self, scan: &CatalogScan) -> AppResult<()> {
        let failure_json = scan
            .failure
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| AppError::internal("JSON_ENCODE", e.to_string()))?;
        self.conn.execute(
            "INSERT INTO scans (
                scan_id, display_name, display_path, target_kind, profile, source, state,
                started_at, completed_at, file_count, folder_count, logical_bytes,
                allocated_bytes, error_count, db_file, failure_json, phase, heartbeat_at,
                paused_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                       ?17, ?18, ?19)
             ON CONFLICT(scan_id) DO UPDATE SET
                display_name = excluded.display_name,
                display_path = excluded.display_path,
                target_kind = excluded.target_kind,
                profile = excluded.profile,
                source = excluded.source,
                state = excluded.state,
                started_at = excluded.started_at,
                completed_at = excluded.completed_at,
                file_count = excluded.file_count,
                folder_count = excluded.folder_count,
                logical_bytes = excluded.logical_bytes,
                allocated_bytes = excluded.allocated_bytes,
                error_count = excluded.error_count,
                db_file = excluded.db_file,
                failure_json = excluded.failure_json,
                phase = excluded.phase,
                heartbeat_at = excluded.heartbeat_at,
                paused_ms = excluded.paused_ms",
            params![
                scan.scan_id.as_str(),
                scan.display_name,
                scan.display_path,
                enum_to_text(&scan.target_kind)?,
                enum_to_text(&scan.profile)?,
                enum_to_text(&scan.source)?,
                enum_to_text(&scan.state)?,
                scan.started_at,
                scan.completed_at,
                u64_to_db(scan.file_count),
                u64_to_db(scan.folder_count),
                u64_to_db(scan.logical_bytes),
                scan.allocated_bytes.map(u64_to_db),
                u64_to_db(scan.error_count),
                scan.db_file,
                failure_json,
                scan.phase.map(|p| enum_to_text(&p)).transpose()?,
                scan.heartbeat_at,
                u64_to_db(scan.paused_ms),
            ],
        )?;
        Ok(())
    }

    /// Cheap lifecycle write for a running scan: state/phase/heartbeat and the
    /// counters committed so far. Never touches the identity columns, so it
    /// cannot resurrect a row deleted meanwhile.
    pub fn update_scan_lifecycle(
        &self,
        scan_id: &ScanId,
        lifecycle: &ScanLifecycle,
    ) -> AppResult<bool> {
        let updated = self.conn.execute(
            "UPDATE scans SET state = ?2, phase = ?3, heartbeat_at = ?4, paused_ms = ?5,
                file_count = ?6, folder_count = ?7, logical_bytes = ?8, error_count = ?9
             WHERE scan_id = ?1",
            params![
                scan_id.as_str(),
                enum_to_text(&lifecycle.state)?,
                lifecycle.phase.map(|p| enum_to_text(&p)).transpose()?,
                lifecycle.heartbeat_at,
                u64_to_db(lifecycle.paused_ms),
                u64_to_db(lifecycle.file_count),
                u64_to_db(lifecycle.folder_count),
                u64_to_db(lifecycle.logical_bytes),
                u64_to_db(lifecycle.error_count),
            ],
        )?;
        Ok(updated > 0)
    }

    pub fn get_scan(&self, scan_id: &ScanId) -> AppResult<Option<CatalogScan>> {
        let scan = self
            .conn
            .query_row(
                &format!("{SCAN_SELECT} WHERE scan_id = ?1"),
                params![scan_id.as_str()],
                scan_from_row,
            )
            .optional()?;
        scan.transpose()
    }

    /// All scans, newest first.
    pub fn list_scans(&self) -> AppResult<Vec<CatalogScan>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{SCAN_SELECT} ORDER BY started_at DESC, scan_id"))?;
        let rows = stmt.query_map([], scan_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Remove the catalog row only; the caller decides about the DB file.
    pub fn remove_scan(&self, scan_id: &ScanId) -> AppResult<bool> {
        let n = self.conn.execute(
            "DELETE FROM scans WHERE scan_id = ?1",
            params![scan_id.as_str()],
        )?;
        Ok(n > 0)
    }

    // ----- saved locations -------------------------------------------------

    pub fn upsert_saved_location(&self, loc: &SavedLocationRow) -> AppResult<()> {
        let exclusions = serde_json::to_string(&loc.default_exclusions)
            .map_err(|e| AppError::internal("JSON_ENCODE", e.to_string()))?;
        self.conn.execute(
            "INSERT INTO saved_locations (
                location_id, display_name, display_path, target_kind, pinned, default_profile,
                default_exclusions_json, last_scanned_at, access, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(location_id) DO UPDATE SET
                display_name = excluded.display_name,
                display_path = excluded.display_path,
                target_kind = excluded.target_kind,
                pinned = excluded.pinned,
                default_profile = excluded.default_profile,
                default_exclusions_json = excluded.default_exclusions_json,
                last_scanned_at = excluded.last_scanned_at,
                access = excluded.access",
            params![
                loc.location_id,
                loc.display_name,
                loc.display_path,
                enum_to_text(&loc.target_kind)?,
                loc.pinned,
                enum_to_text(&loc.default_profile)?,
                exclusions,
                loc.last_scanned_at,
                loc.access,
                loc.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_saved_location(&self, location_id: &str) -> AppResult<Option<SavedLocationRow>> {
        self.conn
            .query_row(
                &format!("{LOCATION_SELECT} WHERE location_id = ?1"),
                params![location_id],
                location_from_row,
            )
            .optional()?
            .transpose()
    }

    pub fn find_saved_location_by_path(
        &self,
        display_path: &str,
    ) -> AppResult<Option<SavedLocationRow>> {
        self.conn
            .query_row(
                &format!("{LOCATION_SELECT} WHERE display_path = ?1"),
                params![display_path],
                location_from_row,
            )
            .optional()?
            .transpose()
    }

    /// Pinned first, then most recently scanned, then name.
    pub fn list_saved_locations(&self) -> AppResult<Vec<SavedLocationRow>> {
        let mut stmt = self.conn.prepare(&format!(
            "{LOCATION_SELECT} ORDER BY pinned DESC, last_scanned_at DESC NULLS LAST, display_name"
        ))?;
        let rows = stmt.query_map([], location_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn remove_saved_location(&self, location_id: &str) -> AppResult<bool> {
        let n = self.conn.execute(
            "DELETE FROM saved_locations WHERE location_id = ?1",
            params![location_id],
        )?;
        Ok(n > 0)
    }

    // ----- duplicate runs --------------------------------------------------

    pub fn upsert_duplicate_run(&self, run: &CatalogDuplicateRun) -> AppResult<()> {
        let failure_json = run
            .failure
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|e| AppError::internal("JSON_ENCODE", e.to_string()))?;
        let p = &run.progress;
        self.conn.execute(
            "INSERT INTO duplicate_runs (
                run_id, state, started_at, completed_at, scope_summary, scope_count,
                min_size_bytes, verify_bytes, algorithm, candidate_files, candidate_bytes,
                hashed_files, bytes_read, failure_count, group_count, duplicate_files,
                redundant_bytes, db_file, failure_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                       ?17, ?18, ?19)
             ON CONFLICT(run_id) DO UPDATE SET
                state = excluded.state,
                completed_at = excluded.completed_at,
                scope_summary = excluded.scope_summary,
                scope_count = excluded.scope_count,
                min_size_bytes = excluded.min_size_bytes,
                verify_bytes = excluded.verify_bytes,
                algorithm = excluded.algorithm,
                candidate_files = excluded.candidate_files,
                candidate_bytes = excluded.candidate_bytes,
                hashed_files = excluded.hashed_files,
                bytes_read = excluded.bytes_read,
                failure_count = excluded.failure_count,
                group_count = excluded.group_count,
                duplicate_files = excluded.duplicate_files,
                redundant_bytes = excluded.redundant_bytes,
                db_file = excluded.db_file,
                failure_json = excluded.failure_json",
            params![
                run.run_id.as_str(),
                enum_to_text(&run.state)?,
                run.started_at,
                run.completed_at,
                run.scope_summary,
                u64_to_db(run.scope_count),
                u64_to_db(run.min_size_bytes),
                run.verify_bytes as i64,
                run.algorithm,
                u64_to_db(p.candidate_files),
                u64_to_db(p.candidate_bytes),
                u64_to_db(p.hashed_files),
                u64_to_db(p.bytes_read),
                u64_to_db(p.failure_count),
                u64_to_db(p.group_count),
                u64_to_db(p.duplicate_files),
                u64_to_db(p.redundant_bytes),
                run.db_file,
                failure_json,
            ],
        )?;
        Ok(())
    }

    /// Cheap heartbeat for a running analysis: state and counters only. Never
    /// touches the identity columns, so it cannot resurrect a deleted row.
    pub fn update_duplicate_run_progress(
        &self,
        run_id: &DuplicateRunId,
        state: DuplicateRunState,
        progress: &DuplicateProgress,
    ) -> AppResult<bool> {
        let updated = self.conn.execute(
            "UPDATE duplicate_runs SET state = ?2, candidate_files = ?3, candidate_bytes = ?4,
                hashed_files = ?5, bytes_read = ?6, failure_count = ?7, group_count = ?8,
                duplicate_files = ?9, redundant_bytes = ?10
             WHERE run_id = ?1",
            params![
                run_id.as_str(),
                enum_to_text(&state)?,
                u64_to_db(progress.candidate_files),
                u64_to_db(progress.candidate_bytes),
                u64_to_db(progress.hashed_files),
                u64_to_db(progress.bytes_read),
                u64_to_db(progress.failure_count),
                u64_to_db(progress.group_count),
                u64_to_db(progress.duplicate_files),
                u64_to_db(progress.redundant_bytes),
            ],
        )?;
        Ok(updated > 0)
    }

    pub fn get_duplicate_run(
        &self,
        run_id: &DuplicateRunId,
    ) -> AppResult<Option<CatalogDuplicateRun>> {
        let row = self
            .conn
            .query_row(
                &format!("{DUPLICATE_RUN_SELECT} WHERE run_id = ?1"),
                params![run_id.as_str()],
                duplicate_run_from_row,
            )
            .optional()?;
        row.transpose()
    }

    /// All runs, newest first.
    pub fn list_duplicate_runs(&self) -> AppResult<Vec<CatalogDuplicateRun>> {
        let mut stmt = self.conn.prepare(&format!(
            "{DUPLICATE_RUN_SELECT} ORDER BY started_at DESC, run_id"
        ))?;
        let rows = stmt.query_map([], duplicate_run_from_row)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    /// Remove the catalog row only; the caller decides about the DB file.
    pub fn remove_duplicate_run(&self, run_id: &DuplicateRunId) -> AppResult<bool> {
        let n = self.conn.execute(
            "DELETE FROM duplicate_runs WHERE run_id = ?1",
            params![run_id.as_str()],
        )?;
        Ok(n > 0)
    }

    // ----- settings --------------------------------------------------------

    /// Read a JSON-encoded, non-secret setting.
    pub fn get_setting<T: DeserializeOwned>(&self, key: &str) -> AppResult<Option<T>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT value_json FROM settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        match raw {
            None => Ok(None),
            Some(json) => serde_json::from_str(&json).map(Some).map_err(|e| {
                AppError::database(
                    "SETTING_DECODE",
                    format!("stored setting {key:?} is invalid"),
                )
                .with_details(e.to_string())
            }),
        }
    }

    pub fn set_setting<T: Serialize>(
        &self,
        key: &str,
        value: &T,
        updated_at: i64,
    ) -> AppResult<()> {
        reject_secret_key(key)?;
        let json = serde_json::to_string(value)
            .map_err(|e| AppError::internal("JSON_ENCODE", e.to_string()))?;
        self.conn.execute(
            "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json,
                                            updated_at = excluded.updated_at",
            params![key, json, updated_at],
        )?;
        Ok(())
    }
}

/// `catalog.db` is plain-text and exportable; secrets belong in the OS secret
/// store (SECURITY_AND_PRIVACY.md). Refuse keys that look like they carry one.
fn reject_secret_key(key: &str) -> AppResult<()> {
    let lower = key.to_ascii_lowercase();
    const MARKERS: [&str; 6] = [
        "secret",
        "password",
        "token",
        "apikey",
        "api_key",
        "credential",
    ];
    if key.trim().is_empty() || MARKERS.iter().any(|m| lower.contains(m)) {
        return Err(AppError::validation(
            "SETTING_KEY_REJECTED",
            "Settings keys must be non-empty and must not name secrets; use the secret store",
        ));
    }
    Ok(())
}

const SCAN_SELECT: &str =
    "SELECT scan_id, display_name, display_path, target_kind, profile, source, state,
        started_at, completed_at, file_count, folder_count, logical_bytes, allocated_bytes,
        error_count, db_file, failure_json, phase, heartbeat_at, paused_ms FROM scans";

fn scan_from_row(r: &Row<'_>) -> rusqlite::Result<AppResult<CatalogScan>> {
    let target_kind: String = r.get(3)?;
    let profile: String = r.get(4)?;
    let source: String = r.get(5)?;
    let state: String = r.get(6)?;
    let failure_json: Option<String> = r.get(15)?;
    let phase: Option<String> = r.get(16)?;
    let scan = (|| -> AppResult<CatalogScan> {
        let failure = failure_json
            .map(|j| serde_json::from_str::<AppError>(&j))
            .transpose()
            .map_err(|e| AppError::database("SCAN_ROW_DECODE", e.to_string()))?;
        Ok(CatalogScan {
            scan_id: ScanId::new(r.get::<_, String>(0)?),
            display_name: r.get(1)?,
            display_path: r.get(2)?,
            target_kind: enum_from_text(&target_kind)?,
            profile: enum_from_text(&profile)?,
            source: enum_from_text(&source)?,
            state: enum_from_text(&state)?,
            started_at: r.get(7)?,
            completed_at: r.get(8)?,
            file_count: u64_from_db(r.get(9)?),
            folder_count: u64_from_db(r.get(10)?),
            logical_bytes: u64_from_db(r.get(11)?),
            allocated_bytes: r.get::<_, Option<i64>>(12)?.map(u64_from_db),
            error_count: u64_from_db(r.get(13)?),
            db_file: r.get(14)?,
            phase: phase.as_deref().map(enum_from_text).transpose()?,
            heartbeat_at: r.get(17)?,
            paused_ms: u64_from_db(r.get(18)?),
            failure,
        })
    })();
    Ok(scan)
}

const DUPLICATE_RUN_SELECT: &str =
    "SELECT run_id, state, started_at, completed_at, scope_summary, scope_count,
        min_size_bytes, verify_bytes, algorithm, candidate_files, candidate_bytes,
        hashed_files, bytes_read, failure_count, group_count, duplicate_files,
        redundant_bytes, db_file, failure_json FROM duplicate_runs";

fn duplicate_run_from_row(r: &Row<'_>) -> rusqlite::Result<AppResult<CatalogDuplicateRun>> {
    let state: String = r.get(1)?;
    let failure_json: Option<String> = r.get(18)?;
    let run = (|| -> AppResult<CatalogDuplicateRun> {
        let failure = failure_json
            .map(|j| serde_json::from_str::<AppError>(&j))
            .transpose()
            .map_err(|e| AppError::database("DUPLICATE_RUN_ROW_DECODE", e.to_string()))?;
        Ok(CatalogDuplicateRun {
            run_id: DuplicateRunId::new(r.get::<_, String>(0)?),
            state: enum_from_text(&state)?,
            started_at: r.get(2)?,
            completed_at: r.get(3)?,
            scope_summary: r.get(4)?,
            scope_count: u64_from_db(r.get(5)?),
            min_size_bytes: u64_from_db(r.get(6)?),
            verify_bytes: r.get::<_, i64>(7)? != 0,
            algorithm: r.get(8)?,
            progress: DuplicateProgress {
                candidate_files: u64_from_db(r.get(9)?),
                candidate_bytes: u64_from_db(r.get(10)?),
                hashed_files: u64_from_db(r.get(11)?),
                bytes_read: u64_from_db(r.get(12)?),
                failure_count: u64_from_db(r.get(13)?),
                group_count: u64_from_db(r.get(14)?),
                duplicate_files: u64_from_db(r.get(15)?),
                redundant_bytes: u64_from_db(r.get(16)?),
            },
            db_file: r.get(17)?,
            failure,
        })
    })();
    Ok(run)
}

const LOCATION_SELECT: &str =
    "SELECT location_id, display_name, display_path, target_kind, pinned, default_profile,
        default_exclusions_json, last_scanned_at, access, created_at FROM saved_locations";

fn location_from_row(r: &Row<'_>) -> rusqlite::Result<AppResult<SavedLocationRow>> {
    let target_kind: String = r.get(3)?;
    let profile: String = r.get(5)?;
    let exclusions_json: String = r.get(6)?;
    let row = (|| -> AppResult<SavedLocationRow> {
        Ok(SavedLocationRow {
            location_id: r.get(0)?,
            display_name: r.get(1)?,
            display_path: r.get(2)?,
            target_kind: enum_from_text(&target_kind)?,
            pinned: r.get::<_, i64>(4)? != 0,
            default_profile: enum_from_text(&profile)?,
            default_exclusions: serde_json::from_str(&exclusions_json)
                .map_err(|e| AppError::database("LOCATION_ROW_DECODE", e.to_string()))?,
            last_scanned_at: r.get(7)?,
            access: r.get(8)?,
            created_at: r.get(9)?,
        })
    })();
    Ok(row)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn scan(id: &str, started: i64) -> CatalogScan {
        CatalogScan {
            scan_id: ScanId::new(id),
            display_name: format!("Scan {id}"),
            display_path: "D:\\Data".into(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Admin,
            source: ScanSource::Local,
            state: ScanState::Running,
            started_at: started,
            completed_at: None,
            file_count: 0,
            folder_count: 0,
            logical_bytes: 0,
            allocated_bytes: None,
            error_count: 0,
            db_file: format!("scans/{id}.db"),
            phase: Some(ScanPhase::Enumerating),
            heartbeat_at: Some(started),
            paused_ms: 0,
            failure: None,
        }
    }

    #[test]
    fn migrates_and_round_trips_scans() {
        let tmp = tempfile::tempdir().unwrap();
        let cat = CatalogDb::open(tmp.path().join("nested").join("catalog.db")).unwrap();
        assert_eq!(
            cat.schema_version().unwrap(),
            CATALOG_MIGRATIONS.last().unwrap().version
        );

        cat.upsert_scan(&scan("a", 10)).unwrap();
        cat.upsert_scan(&scan("b", 20)).unwrap();
        let mut b = scan("b", 20);
        b.state = ScanState::Failed;
        b.failure = Some(AppError::internal("BOOM", "it broke"));
        b.allocated_bytes = Some(42);
        cat.upsert_scan(&b).unwrap();

        let list = cat.list_scans().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].scan_id.as_str(), "b", "newest first");
        assert_eq!(list[0].failure.as_ref().unwrap().code, "BOOM");
        assert_eq!(list[0].allocated_bytes, Some(42));
        assert_eq!(
            cat.get_scan(&ScanId::new("a")).unwrap().unwrap().state,
            ScanState::Running
        );
        assert!(cat.remove_scan(&ScanId::new("a")).unwrap());
        assert!(!cat.remove_scan(&ScanId::new("a")).unwrap());
        assert!(cat.get_scan(&ScanId::new("a")).unwrap().is_none());

        // Reopen: idempotent migration, data persists.
        drop(cat);
        let cat = CatalogDb::open(tmp.path().join("nested").join("catalog.db")).unwrap();
        assert_eq!(cat.list_scans().unwrap().len(), 1);
    }

    #[test]
    fn saved_locations_and_settings() {
        let cat = CatalogDb::open_in_memory().unwrap();
        let loc = SavedLocationRow {
            location_id: "loc-1".into(),
            display_name: "Archive".into(),
            display_path: "\\\\fs01\\archive".into(),
            target_kind: TargetKind::UncPath,
            pinned: false,
            default_profile: ScanProfile::Standard,
            default_exclusions: vec!["*.tmp".into()],
            last_scanned_at: None,
            access: "unknown".into(),
            created_at: 5,
        };
        cat.upsert_saved_location(&loc).unwrap();
        let mut pinned = SavedLocationRow {
            location_id: "loc-2".into(),
            display_path: "C:\\".into(),
            display_name: "System".into(),
            pinned: true,
            ..loc.clone()
        };
        cat.upsert_saved_location(&pinned).unwrap();
        let list = cat.list_saved_locations().unwrap();
        assert_eq!(list[0].location_id, "loc-2", "pinned first");
        assert_eq!(list[1].default_exclusions, vec!["*.tmp".to_string()]);
        pinned.pinned = false;
        pinned.last_scanned_at = Some(9);
        cat.upsert_saved_location(&pinned).unwrap();
        assert_eq!(
            cat.list_saved_locations().unwrap()[0].location_id,
            "loc-2",
            "recently scanned next"
        );
        assert!(cat
            .find_saved_location_by_path("\\\\fs01\\archive")
            .unwrap()
            .is_some());
        assert!(cat.remove_saved_location("loc-1").unwrap());
        assert!(cat.get_saved_location("loc-1").unwrap().is_none());

        #[derive(Debug, PartialEq, Serialize, Deserialize)]
        struct Prefs {
            concurrency: u8,
        }
        assert_eq!(cat.get_setting::<Prefs>("perf").unwrap(), None);
        cat.set_setting("perf", &Prefs { concurrency: 4 }, 1)
            .unwrap();
        cat.set_setting("perf", &Prefs { concurrency: 6 }, 2)
            .unwrap();
        assert_eq!(
            cat.get_setting::<Prefs>("perf").unwrap(),
            Some(Prefs { concurrency: 6 })
        );
        for bad in ["ai.apiKey", "SMB_password", "", "synthetic.token"] {
            assert_eq!(
                cat.set_setting(bad, &Prefs { concurrency: 1 }, 3)
                    .unwrap_err()
                    .code,
                "SETTING_KEY_REJECTED",
                "{bad:?}"
            );
        }
    }

    #[test]
    fn rejects_newer_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("catalog.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", 99).unwrap();
        }
        assert_eq!(
            CatalogDb::open(&path).unwrap_err().code,
            "CATALOG_SCHEMA_TOO_NEW"
        );
    }
}
