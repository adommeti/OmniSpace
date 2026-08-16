//! Crash/restart discovery of incomplete scan databases (PRD §12).
//!
//! A scan interrupted by a crash or forced exit leaves its database in a
//! non-terminal state (`queued`/`running`/`cancelling`). On start-up we:
//!
//! 1. label every such catalog row `failed` with a `SCAN_INTERRUPTED` reason
//!    (cheap, so the UI never shows a phantom "running" scan);
//! 2. finalize each database (indexes + rollups) so the partial result stays
//!    fully queryable;
//! 3. register scan databases the catalog does not know about (orphans) the
//!    same way, and mark catalog rows whose database is missing.
//!
//! Only ids not owned by a live session are touched; the caller runs this
//! before any scan starts (or passes the live ids to skip).

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::db::{AppDirs, CatalogDb, CatalogScan, ScanDb, ScanWriter};
use crate::domain::{ScanId, ScanSource, ScanState};
use crate::error::{AppError, AppResult, ErrorCategory};

use super::summary::allocated_available;

/// What happened to one discovered scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveredScan {
    pub scan_id: ScanId,
    pub previous_state: ScanState,
    /// `Failed` after successful labelling; may carry a finalize failure.
    pub state: ScanState,
    pub orphan: bool,
    pub db_missing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<AppError>,
}

pub fn interrupted_error() -> AppError {
    AppError::new(
        ErrorCategory::Operation,
        "SCAN_INTERRUPTED",
        "The application closed before this scan finished; results are partial",
    )
}

/// Same error enriched with the lifecycle metadata the scan persisted while it
/// ran (PRD §12): which phase it was in, when it was last alive and how far it
/// had got. Without it a recovered scan can only say "something happened".
fn interrupted_error_for(row: &CatalogScan) -> AppError {
    let phase = row
        .phase
        .map(|p| enum_label(p).to_string())
        .unwrap_or_else(|| "starting".to_string());
    let seen = row.file_count + row.folder_count;
    let last_alive = row
        .heartbeat_at
        .map(super::time::iso8601_utc)
        .unwrap_or_else(|| "unknown".to_string());
    interrupted_error().with_details(format!(
        "Last alive {last_alive} while {phase}; {seen} objects had been committed"
    ))
}

fn enum_label(phase: crate::domain::ScanPhase) -> &'static str {
    use crate::domain::ScanPhase;
    match phase {
        ScanPhase::Queued => "queued",
        ScanPhase::Enumerating => "enumerating",
        ScanPhase::Aggregating => "aggregating folder sizes",
        ScanPhase::Enriching => "resolving owners",
        ScanPhase::Finalizing => "finalizing",
    }
}

/// Discover and label incomplete scans. `skip` holds ids of live sessions.
pub fn recover_incomplete_scans(
    dirs: &AppDirs,
    catalog: &CatalogDb,
    skip: &HashSet<ScanId>,
    now_ms: i64,
) -> AppResult<Vec<RecoveredScan>> {
    let mut recovered = Vec::new();

    // Pass 1: catalog rows still marked active → failed/interrupted (cheap).
    let mut to_finalize: Vec<CatalogScan> = Vec::new();
    for row in catalog.list_scans()? {
        if row.state.is_terminal()
            || skip.contains(&row.scan_id)
            || row.source == ScanSource::Imported
        {
            continue;
        }
        let previous_state = row.state;
        let mut labelled = row.clone();
        labelled.state = ScanState::Failed;
        labelled.completed_at = Some(now_ms);
        let db_path = dirs.scan_db(&row.scan_id);
        let db_missing = db_path.as_ref().map(|p| !p.exists()).unwrap_or(true);
        labelled.failure = Some(if db_missing {
            AppError::database(
                "SCAN_DB_MISSING",
                "The scan database is missing; the scan cannot be inspected",
            )
        } else {
            interrupted_error_for(&row)
        });
        catalog.upsert_scan(&labelled)?;
        recovered.push(RecoveredScan {
            scan_id: row.scan_id.clone(),
            previous_state,
            state: ScanState::Failed,
            orphan: false,
            db_missing,
            failure: labelled.failure.clone(),
        });
        if !db_missing {
            to_finalize.push(labelled);
        }
    }

    // Pass 2: orphan databases (no catalog row) — register then finalize.
    let known: HashSet<ScanId> = catalog
        .list_scans()?
        .into_iter()
        .map(|r| r.scan_id)
        .collect();
    for entry in scan_db_files(&dirs.scans_dir())? {
        let Some(scan_id) = entry.file_stem().and_then(|s| s.to_str()).map(ScanId::new) else {
            continue;
        };
        if known.contains(&scan_id) || skip.contains(&scan_id) || dirs.scan_db(&scan_id).is_err() {
            continue;
        }
        let meta = match ScanDb::open_read_only(&entry).and_then(|db| db.metadata()) {
            Ok(meta) => meta,
            // Unreadable orphan: leave the file alone, report it.
            Err(err) => {
                recovered.push(RecoveredScan {
                    scan_id,
                    previous_state: ScanState::Failed,
                    state: ScanState::Failed,
                    orphan: true,
                    db_missing: false,
                    failure: Some(err),
                });
                continue;
            }
        };
        let previous_state = meta.state;
        let interrupted = !meta.state.is_terminal();
        let mut row = CatalogScan {
            scan_id: scan_id.clone(),
            display_name: meta.root_display_path.clone(),
            display_path: meta.root_display_path.clone(),
            target_kind: meta.target_kind,
            profile: meta.profile,
            source: ScanSource::Local,
            state: if interrupted {
                ScanState::Failed
            } else {
                meta.state
            },
            started_at: meta.started_at,
            completed_at: meta.completed_at.or(Some(now_ms)),
            file_count: 0,
            folder_count: 0,
            logical_bytes: 0,
            allocated_bytes: None,
            error_count: 0,
            db_file: format!("scans/{}.db", scan_id.as_str()),
            phase: (!interrupted).then_some(crate::domain::ScanPhase::Finalizing),
            heartbeat_at: meta.completed_at,
            paused_ms: 0,
            failure: interrupted.then(interrupted_error),
            // Recovery rebuilds the row from the database it found; whether a
            // file operation invalidated it is preserved below.
            stale_at: None,
        };
        row.apply_metadata(&meta, allocated_available(&meta));
        row.state = if interrupted {
            ScanState::Failed
        } else {
            meta.state
        };
        catalog.upsert_scan(&row)?;
        recovered.push(RecoveredScan {
            scan_id,
            previous_state,
            state: row.state,
            orphan: true,
            db_missing: false,
            failure: row.failure.clone(),
        });
        if interrupted {
            to_finalize.push(row);
        }
    }

    // Pass 3: finalize databases so partial results are fully queryable.
    for row in to_finalize {
        let outcome = finalize_interrupted(dirs, &row, now_ms);
        let mut updated = row.clone();
        match outcome {
            Ok(meta) => updated.apply_metadata(&meta, allocated_available(&meta)),
            Err(err) => {
                updated.failure = Some(
                    interrupted_error_for(&row)
                        .with_details(format!("recovery finalize failed: {err}")),
                );
            }
        }
        updated.state = ScanState::Failed;
        updated.phase = None;
        catalog.upsert_scan(&updated)?;
        if let Some(r) = recovered.iter_mut().find(|r| r.scan_id == row.scan_id) {
            r.failure = updated.failure.clone();
        }
    }

    Ok(recovered)
}

fn finalize_interrupted(
    dirs: &AppDirs,
    row: &CatalogScan,
    now_ms: i64,
) -> AppResult<crate::domain::ScanMetadata> {
    let path = dirs.scan_db(&row.scan_id)?;
    let db = ScanDb::open(&path)?;
    let meta = db.metadata()?;
    if meta.state.is_terminal() {
        return Ok(meta);
    }
    let writer = ScanWriter::resume(db)?;
    let db = writer.finalize(ScanState::Failed, now_ms)?;
    db.metadata()
}

fn scan_db_files(dir: &Path) -> AppResult<Vec<std::path::PathBuf>> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(err) => return Err(AppError::from(err).with_path(dir.to_string_lossy().into_owned())),
    };
    for entry in entries {
        let entry = entry.map_err(AppError::from)?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("db") && path.is_file() {
            out.push(path);
        }
    }
    out.sort();
    Ok(out)
}
