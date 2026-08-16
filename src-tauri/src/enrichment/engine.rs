//! Owner enrichment pass over a finished scan database.
//!
//! ```text
//!   main thread: page nodes by id ──chunks──▶ bounded job channel ──▶ [worker 1..N]
//!        ▲                                                                │
//!        └──────── results (one per chunk, capacity = chunks per page) ◀──┘
//!   main thread: UPDATE nodes SET owner_sid … / INSERT scan_errors  (one tx per page)
//!   then: DISTINCT owner_sid ──▶ SidResolver (cached) ──▶ owner_names
//! ```
//!
//! Memory is bounded by one page of `(id, path)` pairs plus their results.
//! Cancellation is honoured between chunks; whatever was written stays and
//! `scan_metadata.owner_state` reads `partial`. Individual lookup failures
//! are `scan_errors` rows (`phase = "owner"`) and never stop the pass.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use rusqlite::{params, Transaction};

use crate::db::{ScanDb, SCAN_DB_SECONDARY_INDEXES};
use crate::domain::{CancellationToken, EnrichmentState};
use crate::error::{AppError, AppResult};

use super::{OwnerEnricher, OwnerLookupError, SidResolver};

/// `scan_errors.phase` for owner lookup / SID resolution failures.
pub const PHASE_OWNER: &str = "owner";

pub const OWNER_WORKERS_LIMIT: usize = 32;
pub const OWNER_PAGE_RANGE: (usize, usize) = (100, 20_000);

/// Bounds for one enrichment pass. `workers` is normally the scan's worker
/// permit count so enrichment never exceeds what enumeration was allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerEnrichmentConfig {
    pub workers: usize,
    /// Rows fetched (and committed) per page.
    pub page_size: usize,
    /// Rows handed to a worker at once.
    pub chunk_size: usize,
}

impl Default for OwnerEnrichmentConfig {
    fn default() -> Self {
        Self {
            workers: 4,
            page_size: 2_000,
            chunk_size: 64,
        }
    }
}

impl OwnerEnrichmentConfig {
    pub fn validated(self) -> Self {
        let page_size = self.page_size.clamp(OWNER_PAGE_RANGE.0, OWNER_PAGE_RANGE.1);
        Self {
            workers: self.workers.clamp(1, OWNER_WORKERS_LIMIT),
            page_size,
            chunk_size: self.chunk_size.clamp(1, page_size),
        }
    }
}

/// Throttle-free progress snapshot handed to the caller after every page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OwnerProgress {
    pub nodes_total: u64,
    pub nodes_done: u64,
    pub owners_set: u64,
    pub errors: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OwnerEnrichmentOutcome {
    pub state: EnrichmentState,
    pub nodes_visited: u64,
    pub owners_set: u64,
    /// Lookup + resolution failures recorded as scan errors.
    pub errors: u64,
    pub unique_sids: u64,
    pub resolved_sids: u64,
}

type Lookup = (i64, String, Result<Option<String>, OwnerLookupError>);
type Job = Vec<(i64, String)>;

/// Run the pass. `db` must be open read/write on a scan whose enumeration
/// has finished (rows are stable). Returns the outcome; the database carries
/// the same facts (`owner_state`, `owner_names`, `scan_errors`).
pub fn enrich_owners(
    db: &mut ScanDb,
    enricher: &dyn OwnerEnricher,
    resolver: &dyn SidResolver,
    config: OwnerEnrichmentConfig,
    cancellation: &CancellationToken,
    on_progress: &mut dyn FnMut(&OwnerProgress),
    now_ms: fn() -> i64,
) -> AppResult<OwnerEnrichmentOutcome> {
    let config = config.validated();
    let conn = db.connection_mut();
    let nodes_total: i64 = conn.query_row("SELECT COUNT(*) FROM nodes", [], |r| r.get(0))?;
    let mut progress = OwnerProgress {
        nodes_total: u64::try_from(nodes_total).unwrap_or(0),
        ..OwnerProgress::default()
    };
    let mut outcome = OwnerEnrichmentOutcome::default();

    // A crash from here on leaves a truthful "partial" marker; the owner
    // index is rebuilt at the end (bulk build beats per-row maintenance).
    conn.execute_batch(
        "UPDATE scan_metadata SET owner_state = 'partial';
         DROP INDEX IF EXISTS idx_nodes_owner;",
    )?;

    let chunks_per_page = config.page_size.div_ceil(config.chunk_size);
    let (job_tx, job_rx) = sync_channel::<Job>(config.workers.saturating_mul(2).max(1));
    let (res_tx, res_rx) = sync_channel::<Vec<Lookup>>(chunks_per_page);
    let job_rx = Arc::new(Mutex::new(job_rx));

    let mut state = EnrichmentState::Complete;
    let pass = thread::scope(|scope| -> AppResult<()> {
        for n in 0..config.workers {
            let job_rx = Arc::clone(&job_rx);
            let res_tx = res_tx.clone();
            thread::Builder::new()
                .name(format!("omnispace-owner-{n}"))
                .spawn_scoped(scope, move || {
                    owner_worker(&job_rx, &res_tx, enricher, cancellation)
                })
                .map_err(AppError::from)?;
        }
        drop(res_tx);

        let mut last_id = 0i64;
        loop {
            if cancellation.is_cancelled() {
                state = EnrichmentState::Partial;
                break;
            }
            let page = fetch_page(conn, last_id, config.page_size)?;
            if page.is_empty() {
                break;
            }
            last_id = page.last().map(|(id, _)| *id).unwrap_or(last_id);
            let mut expected = 0usize;
            for chunk in page.chunks(config.chunk_size) {
                if job_tx.send(chunk.to_vec()).is_err() {
                    return Err(AppError::internal(
                        "OWNER_WORKERS_STOPPED",
                        "Owner enrichment workers stopped unexpectedly",
                    ));
                }
                expected += 1;
            }
            let mut results: Vec<Lookup> = Vec::with_capacity(page.len());
            for _ in 0..expected {
                match res_rx.recv() {
                    Ok(mut chunk) => results.append(&mut chunk),
                    Err(_) => {
                        return Err(AppError::internal(
                            "OWNER_WORKERS_STOPPED",
                            "Owner enrichment workers stopped unexpectedly",
                        ))
                    }
                }
            }
            let (set, failed) = apply_page(conn, &results)?;
            outcome.nodes_visited += results.len() as u64;
            outcome.owners_set += set;
            outcome.errors += failed;
            progress.nodes_done = outcome.nodes_visited;
            progress.owners_set = outcome.owners_set;
            progress.errors = outcome.errors;
            on_progress(&progress);
        }
        drop(job_tx);
        Ok(())
    });
    pass?;

    // Resolve each distinct SID once (the resolver caches across scans).
    if state == EnrichmentState::Complete && !cancellation.is_cancelled() {
        let sids = distinct_sids(conn)?;
        outcome.unique_sids = sids.len() as u64;
        let resolved = resolve_all(&sids, resolver, config.workers, cancellation);
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO owner_names (sid, account, resolved_at) VALUES (?1, ?2, ?3)",
            )?;
            let mut error = tx.prepare(
                "INSERT INTO scan_errors (node_id, path, phase, os_code, message)
                 VALUES (NULL, ?1, ?2, ?3, ?4)",
            )?;
            let now = now_ms();
            for (sid, result) in &resolved {
                match result {
                    Ok(account) => {
                        if account.is_some() {
                            outcome.resolved_sids += 1;
                        }
                        insert.execute(params![sid, account, now])?;
                    }
                    Err(err) => {
                        outcome.errors += 1;
                        insert.execute(params![sid, Option::<String>::None, now])?;
                        error.execute(params![
                            sid,
                            PHASE_OWNER,
                            err.os_code,
                            format!("SID could not be resolved: {}", err.message)
                        ])?;
                    }
                }
            }
        }
        tx.commit()?;
        if resolved.len() < sids.len() {
            state = EnrichmentState::Partial;
        }
    } else {
        state = EnrichmentState::Partial;
    }

    // Rebuild the owner index and record the outcome.
    for (name, sql) in SCAN_DB_SECONDARY_INDEXES {
        if *name == "idx_nodes_owner" {
            conn.execute_batch(sql)?;
        }
    }
    conn.execute(
        "UPDATE scan_metadata SET owner_state = ?1,
            error_count = (SELECT COUNT(*) FROM scan_errors)",
        params![crate::db::codec::enum_to_text(&state)?],
    )?;
    outcome.state = state;
    Ok(outcome)
}

fn owner_worker(
    jobs: &Mutex<Receiver<Job>>,
    results: &SyncSender<Vec<Lookup>>,
    enricher: &dyn OwnerEnricher,
    cancellation: &CancellationToken,
) {
    loop {
        let job = {
            let rx = jobs.lock().unwrap_or_else(PoisonError::into_inner);
            rx.recv()
        };
        let Ok(job) = job else { return };
        let mut out: Vec<Lookup> = Vec::with_capacity(job.len());
        for (id, path) in job {
            if cancellation.is_cancelled() {
                // Report the rest as "not looked up" without failing them:
                // an untouched row is neither an owner nor an error.
                out.push((id, path, Ok(None)));
                continue;
            }
            let result = catch_unwind(AssertUnwindSafe(|| enricher.owner_sid(&path)))
                .unwrap_or_else(|_| {
                    Err(OwnerLookupError::new(
                        None,
                        "owner lookup stopped unexpectedly",
                    ))
                });
            out.push((id, path, result));
        }
        if results.send(out).is_err() {
            return;
        }
    }
}

fn fetch_page(conn: &rusqlite::Connection, after_id: i64, limit: usize) -> AppResult<Job> {
    let mut stmt = conn
        .prepare_cached("SELECT id, display_path FROM nodes WHERE id > ?1 ORDER BY id LIMIT ?2")?;
    let rows = stmt.query_map(params![after_id, limit as i64], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
    })?;
    let mut page = Vec::with_capacity(limit.min(4_096));
    for row in rows {
        page.push(row?);
    }
    Ok(page)
}

/// Write one page's results in a single transaction. Returns (owners set,
/// failures recorded).
fn apply_page(conn: &mut rusqlite::Connection, results: &[Lookup]) -> AppResult<(u64, u64)> {
    let tx: Transaction<'_> = conn.transaction()?;
    let mut set = 0u64;
    let mut failed = 0u64;
    {
        let mut update = tx.prepare_cached("UPDATE nodes SET owner_sid = ?1 WHERE id = ?2")?;
        let mut error = tx.prepare_cached(
            "INSERT INTO scan_errors (node_id, path, phase, os_code, message)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (id, path, result) in results {
            match result {
                Ok(Some(sid)) => {
                    update.execute(params![sid, id])?;
                    set += 1;
                }
                Ok(None) => {}
                Err(err) => {
                    error.execute(params![id, path, PHASE_OWNER, err.os_code, err.message])?;
                    failed += 1;
                }
            }
        }
    }
    tx.commit()?;
    Ok((set, failed))
}

fn distinct_sids(conn: &rusqlite::Connection) -> AppResult<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT owner_sid FROM nodes WHERE owner_sid IS NOT NULL ORDER BY owner_sid",
    )?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Resolve SIDs on up to `workers` threads (a domain lookup can block for
/// seconds when a controller is unreachable). Stops early on cancellation;
/// the returned list then holds fewer entries than `sids`.
fn resolve_all(
    sids: &[String],
    resolver: &dyn SidResolver,
    workers: usize,
    cancellation: &CancellationToken,
) -> Vec<(String, Result<Option<String>, OwnerLookupError>)> {
    if sids.is_empty() {
        return Vec::new();
    }
    let workers = workers.clamp(1, sids.len());
    let per = sids.len().div_ceil(workers);
    let mut out = Vec::with_capacity(sids.len());
    thread::scope(|scope| {
        let handles: Vec<_> = sids
            .chunks(per)
            .map(|slice| {
                scope.spawn(move || {
                    let mut part = Vec::with_capacity(slice.len());
                    for sid in slice {
                        if cancellation.is_cancelled() {
                            break;
                        }
                        let r = catch_unwind(AssertUnwindSafe(|| resolver.resolve(sid)))
                            .unwrap_or_else(|_| {
                                Err(OwnerLookupError::new(
                                    None,
                                    "SID resolution stopped unexpectedly",
                                ))
                            });
                        part.push((sid.clone(), r));
                    }
                    part
                })
            })
            .collect();
        for h in handles {
            if let Ok(mut part) = h.join() {
                out.append(&mut part);
            }
        }
    });
    out
}
