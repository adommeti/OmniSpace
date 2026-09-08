//! `QueryService` over per-scan SQLite databases.
//!
//! One cached read-only connection per scan (WAL lets it read while the scan's
//! writer commits). Every statement is parameterised and every list is bounded.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};

use crate::db::{hard_link_stats, AppDirs, ScanDb};
use crate::domain::{
    AgeBucket, DirectoryStats, ExtensionStat, FileRecord, HardLinkStats, NodeId, ObjectType,
    OwnerStat, ScanId, ScanMetadata,
};
use crate::error::{AppError, AppResult};

use super::{
    AgeBreakdown, AgeBreakdownRequest, Breakdown, NodeEntry, NodeFilter, NodeSortKey,
    OwnerBreakdownRequest, Page, PageRequest, QueryService, ScanErrorEntry, ScopeSummary,
    SearchRequest, SearchResult, SearchTotals, SortDirection, SortSpec,
    DEFAULT_AGE_THRESHOLDS_DAYS, MAX_ANCESTRY_DEPTH, MAX_BREAKDOWN_LIMIT,
};

const DAY_MS: i64 = 86_400_000;

/// Resolves a scan id to its database file. `AppDirs` is the production
/// locator; tests point at temp files.
pub trait ScanDbLocator: Send + Sync {
    fn locate(&self, scan_id: &ScanId) -> AppResult<PathBuf>;
}

impl ScanDbLocator for AppDirs {
    fn locate(&self, scan_id: &ScanId) -> AppResult<PathBuf> {
        self.scan_db(scan_id)
    }
}

/// How many scan connections stay open at once.
///
/// Each one is an open file handle plus up to `cache_size` (64 MiB) of SQLite
/// page cache, so the cache has to be bounded rather than grow with every scan
/// the user ever opens (PRD PR-2: memory bounded by window sizes, not by
/// retention). Comfortably more than the workspace (one scan) plus the compare
/// views that will follow.
const MAX_CACHED_CONNECTIONS: usize = 4;

#[derive(Default)]
struct ConnectionCache {
    open: HashMap<ScanId, Arc<Mutex<ScanDb>>>,
    /// Least-recently-used first.
    order: VecDeque<ScanId>,
}

impl ConnectionCache {
    fn touch(&mut self, scan_id: &ScanId) {
        if let Some(pos) = self.order.iter().position(|id| id == scan_id) {
            self.order.remove(pos);
        }
        self.order.push_back(scan_id.clone());
    }

    fn remove(&mut self, scan_id: &ScanId) {
        self.open.remove(scan_id);
        if let Some(pos) = self.order.iter().position(|id| id == scan_id) {
            self.order.remove(pos);
        }
    }

    /// Insert and drop the least recently used entries over the cap. A handle
    /// still in use by a running query stays alive through its `Arc`; only the
    /// cache stops holding it.
    fn insert(&mut self, scan_id: ScanId, db: Arc<Mutex<ScanDb>>) {
        self.open.insert(scan_id.clone(), db);
        self.touch(&scan_id);
        while self.open.len() > MAX_CACHED_CONNECTIONS {
            match self.order.pop_front() {
                Some(oldest) => {
                    self.open.remove(&oldest);
                }
                None => break,
            }
        }
    }
}

pub struct SqliteQueryService {
    locator: Box<dyn ScanDbLocator>,
    connections: Mutex<ConnectionCache>,
}

impl SqliteQueryService {
    pub fn new(locator: impl ScanDbLocator + 'static) -> Self {
        Self {
            locator: Box::new(locator),
            connections: Mutex::new(ConnectionCache::default()),
        }
    }

    /// Drop the cached connection (call before deleting a scan database).
    pub fn evict(&self, scan_id: &ScanId) {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(scan_id);
    }

    /// Scan databases currently held open (bounded by `MAX_CACHED_CONNECTIONS`).
    pub fn cached_connections(&self) -> usize {
        self.connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .open
            .len()
    }

    fn db(&self, scan_id: &ScanId) -> AppResult<Arc<Mutex<ScanDb>>> {
        let mut cache = self
            .connections
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(db) = cache.open.get(scan_id) {
            let db = Arc::clone(db);
            cache.touch(scan_id);
            return Ok(db);
        }
        let path = self.locator.locate(scan_id)?;
        let db = Arc::new(Mutex::new(ScanDb::open_read_only(&path)?));
        cache.insert(scan_id.clone(), Arc::clone(&db));
        Ok(db)
    }

    /// Run `f` against the scan's connection with fresh metadata.
    fn with_db<T>(
        &self,
        scan_id: &ScanId,
        f: impl FnOnce(&Connection, &ScanMetadata) -> AppResult<T>,
    ) -> AppResult<T> {
        let db = self.db(scan_id)?;
        let guard = db.lock().unwrap_or_else(PoisonError::into_inner);
        let meta = guard.metadata()?;
        f(guard.connection(), &meta)
    }
}

// ---------------------------------------------------------------------------
// SQL building blocks
// ---------------------------------------------------------------------------

/// Columns for a node row (aliases `n` = nodes, `s` = directory_stats).
const NODE_COLUMNS: &str =
    "n.id, n.parent_id, n.depth, n.name, n.display_path, n.extension, n.object_type,
    n.logical_size, n.allocated_size, n.created_at, n.modified_at, n.attributes,
    n.reparse_tag, n.owner_sid, n.file_identity, n.hard_link_count,
    s.file_count, s.folder_count, s.logical_bytes, s.allocated_bytes_known,
    s.allocated_unknown_count, s.error_count, s.newest_modified_at,
    (SELECT COUNT(*) FROM scan_errors e WHERE e.node_id = n.id)";

const NODE_FROM: &str = "FROM nodes n LEFT JOIN directory_stats s ON s.node_id = n.id";

/// Recursive CTE enumerating a directory subtree (directories only; files are
/// then matched through `parent_id IN sub`). Binds one parameter.
///
/// Two forms, chosen by whether the scan has been finalized:
///
/// * **finalized** — `idx_nodes_dir_parent` (partial index on directory rows)
///   covers the recursion, so it never leaves the index. Measured on the 2M-row
///   fixture, whole-tree scope: 3.25 s → 0.047 s (ADR-003).
/// * **running** — a scan in progress has no secondary indexes and no `ANALYZE`
///   statistics. There the unary `+` is still required to keep the planner off
///   `idx_nodes_type_depth`, which costs 82 s on the same tree.
const SUBTREE_CTE_INDEXED: &str = "WITH RECURSIVE sub(id) AS (
    SELECT ? UNION ALL
    SELECT n2.id FROM nodes n2 JOIN sub ON n2.parent_id = sub.id WHERE n2.object_type = 1
)";

const SUBTREE_CTE_UNINDEXED: &str = "WITH RECURSIVE sub(id) AS (
    SELECT ? UNION ALL
    SELECT n2.id FROM nodes n2 JOIN sub ON n2.parent_id = sub.id WHERE +n2.object_type = 1
)";

/// `aggregates_ready` means finalize ran, so the secondary indexes exist.
fn subtree_cte(aggregates_ready: bool) -> &'static str {
    if aggregates_ready {
        SUBTREE_CTE_INDEXED
    } else {
        SUBTREE_CTE_UNINDEXED
    }
}

fn node_from_row(r: &Row<'_>) -> rusqlite::Result<NodeEntry> {
    let object_type = ObjectType::from_db(r.get(6)?);
    let dir_file_count: Option<i64> = r.get(16)?;
    let stats = match dir_file_count {
        Some(file_count) if object_type == ObjectType::Directory => Some(DirectoryStats {
            node_id: NodeId(r.get(0)?),
            file_count: to_u64(file_count),
            folder_count: to_u64(r.get(17)?),
            logical_bytes: to_u64(r.get(18)?),
            allocated_bytes_known: to_u64(r.get(19)?),
            allocated_unknown_count: to_u64(r.get(20)?),
            error_count: to_u64(r.get(21)?),
            newest_modified_at: r.get(22)?,
        }),
        _ => None,
    };
    let own_errors: i64 = r.get(23)?;
    let error_count = stats.map_or(to_u64(own_errors), |s| s.error_count);
    Ok(NodeEntry {
        node: FileRecord {
            node_id: NodeId(r.get(0)?),
            parent_id: r.get::<_, Option<i64>>(1)?.map(NodeId),
            depth: r.get::<_, i64>(2)?.try_into().unwrap_or(0),
            name: r.get(3)?,
            display_path: r.get(4)?,
            object_type,
            logical_size: to_u64(r.get(7)?),
            allocated_size: r.get::<_, Option<i64>>(8)?.map(to_u64),
            created_at: r.get(9)?,
            modified_at: r.get(10)?,
            attributes: r.get::<_, Option<i64>>(11)?.map(|v| v as u32),
            reparse_tag: r.get::<_, Option<i64>>(12)?.map(|v| v as u32),
            owner_sid: r.get(13)?,
            file_identity: r.get(14)?,
            hard_link_count: r.get::<_, Option<i64>>(15)?.map(|v| v as u32),
        },
        extension: r.get(5)?,
        stats,
        error_count,
    })
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

fn order_clause(sort: SortSpec) -> String {
    order_clause_for(sort, false)
}

/// `files_only`: the result set cannot contain directories, so size sorts use
/// the row's own columns instead of `COALESCE(rollup, own)`. That lets SQLite
/// run a top-N sort over `nodes` alone (no `directory_stats` lookup per row):
/// measured 0.25 s vs 3.7 s for "largest files first" over 2M rows.
fn order_clause_for(sort: SortSpec, files_only: bool) -> String {
    let dir = match sort.direction {
        SortDirection::Asc => "ASC",
        SortDirection::Desc => "DESC",
    };
    let (logical, allocated) = if files_only {
        ("n.logical_size", "n.allocated_size")
    } else {
        (
            "COALESCE(s.logical_bytes, n.logical_size)",
            "COALESCE(s.allocated_bytes_known, n.allocated_size)",
        )
    };
    let expr = match sort.key {
        NodeSortKey::Name => "n.name COLLATE NOCASE".to_string(),
        NodeSortKey::LogicalSize => logical.to_string(),
        NodeSortKey::AllocatedSize => {
            // Unknown allocated sizes always sort last.
            return format!(
                "{allocated} IS NULL ASC, {allocated} {dir}, n.name COLLATE NOCASE ASC"
            );
        }
        NodeSortKey::ModifiedAt => "n.modified_at".to_string(),
        NodeSortKey::CreatedAt => "n.created_at".to_string(),
        NodeSortKey::Extension => "n.extension IS NULL ASC, n.extension".to_string(),
        NodeSortKey::Path => "n.display_path COLLATE NOCASE".to_string(),
    };
    // Unknown timestamps sort last in both directions, matching the mock's
    // `compareNodes`. `NULLS LAST` rather than an `IS NULL` prefix so
    // `idx_nodes_modified` still drives the ordering (an `IS NULL` leading
    // term forces a full temp-B-tree sort).
    let nulls = match sort.key {
        NodeSortKey::ModifiedAt | NodeSortKey::CreatedAt => " NULLS LAST",
        _ => "",
    };
    format!("{expr} {dir}{nulls}, n.name COLLATE NOCASE ASC, n.id ASC")
}

/// Escape `%`, `_` and the escape char for a `LIKE ... ESCAPE '!'` pattern.
fn like_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    for ch in text.chars() {
        if matches!(ch, '%' | '_' | '!') {
            out.push('!');
        }
        out.push(ch);
    }
    out
}

/// Shortest search term the trigram index can answer. Shorter terms have no
/// trigram to look up (`MATCH` would return nothing), so they stay on `LIKE`.
const FTS_MIN_CHARS: usize = 3;

/// FTS5 query for "`column` contains `text` as a substring": every trigram
/// of `text`, each a column-qualified quoted string, joined with `AND`.
///
/// `nodes_fts` is `detail='column'` (no positions), and FTS5 refuses phrase
/// queries on such a table, so the query cannot simply be `"text"` and let the
/// tokenizer split it. Spelling the trigrams out is what FTS5's own
/// `LIKE`-on-a-trigram-table optimisation does internally. Inside an FTS5
/// string the only special character is `"`, escaped by doubling; `%`, `_`,
/// `*`, `:` and `!` are literal.
///
/// A row matches when its column contains every trigram -- under FTS5's
/// Unicode case folding, which is *wider* than `LIKE`'s ASCII-only folding,
/// and without the trigrams having to be adjacent. Both make the match a
/// superset of the `LIKE` result; [`apply_filter`] keeps the original `LIKE`
/// predicate alongside it so the final rows are identical to the unindexed
/// path, and only the candidate set comes from the index.
///
/// Callers check [`fts_can_serve`] first; on shorter text this returns an
/// empty query, which FTS5 would reject.
fn fts_query(column: &str, text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut terms: Vec<String> = Vec::new();
    for window in chars.windows(FTS_MIN_CHARS) {
        let trigram: String = window.iter().collect();
        let term = format!("{column}:\"{}\"", trigram.replace('"', "\"\""));
        if !terms.contains(&term) {
            terms.push(term);
        }
    }
    terms.join(" AND ")
}

/// True when the trigram index can serve `text` (see [`FTS_MIN_CHARS`]).
fn fts_can_serve(text: &str) -> bool {
    text.chars().count() >= FTS_MIN_CHARS
}

/// Accumulates `WHERE` fragments and their positional parameters.
#[derive(Default)]
struct Where {
    clauses: Vec<String>,
    params: Vec<Value>,
}

impl Where {
    fn push(&mut self, clause: &str, values: impl IntoIterator<Item = Value>) {
        self.clauses.push(clause.to_string());
        self.params.extend(values);
    }

    fn sql(&self) -> String {
        if self.clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", self.clauses.join(" AND "))
        }
    }
}

/// `INDEXED BY` hint for root-scope file aggregates. SQLite otherwise tends
/// to pick a *non-covering* partial index and pays one table lookup per row
/// (ADR-003). Only valid once finalize created the secondary indexes.
fn files_index_hint(scope: Option<NodeId>, aggregates_ready: bool, index: &str) -> String {
    if scope.is_none() && aggregates_ready {
        format!("INDEXED BY {index}")
    } else {
        String::new()
    }
}

/// Subtree size at which driving a scoped top-N from `idx_nodes_file_size`
/// starts to beat fanning the subtree out through `idx_nodes_parent`.
///
/// The two costs move in opposite directions. Fanning out visits every file in
/// the subtree (cost ∝ subtree size); driving from the global size index walks
/// it until `limit` rows fall inside the subtree (cost ∝ total files ÷ subtree
/// size). Measured on the 2M-row fixture, top 100 files by size (ADR-003):
///
/// | subtree files | fan-out  | `INDEXED BY` |
/// | ------------: | -------: | -----------: |
/// |            16 |   0.0 ms |    2814.2 ms |
/// |           302 |   0.2 ms |     855.6 ms |
/// |         2 857 |   2.2 ms |     138.2 ms |
/// |        10 002 |   8.5 ms |      13.8 ms |
/// |        21 441 |  36.6 ms |       6.1 ms |
/// |       145 897 | 251.2 ms |       5.8 ms |
/// |     1 920 039 | 2878.3 ms |     71.6 ms |
///
/// `INDEXED BY` is a hard directive with no fallback, so the threshold sits
/// just above the ~12k crossover: both plans are single-digit milliseconds
/// there, which makes a misjudgement cheap in either direction.
const SCOPED_TOP_N_INDEX_THRESHOLD: u64 = 20_000;

/// `INDEXED BY idx_nodes_file_size` for a top-N-by-size over `scope`, but only
/// when the subtree is big enough for it to pay (see
/// [`SCOPED_TOP_N_INDEX_THRESHOLD`]). The whole-scan case always qualifies:
/// the planner picks that index unaided there.
fn top_n_size_index_hint(
    conn: &Connection,
    scope: Option<NodeId>,
    meta: &ScanMetadata,
) -> AppResult<&'static str> {
    if !meta.aggregates_ready {
        return Ok("");
    }
    let files = match scope {
        // Unhinted the planner already scans `idx_nodes_file_size` here.
        None => return Ok(""),
        Some(id) => conn
            .query_row(
                "SELECT file_count FROM directory_stats WHERE node_id = ?1",
                params![id.0],
                |r| r.get::<_, i64>(0),
            )
            .optional()?
            .map_or(0, to_u64),
    };
    if files >= SCOPED_TOP_N_INDEX_THRESHOLD {
        Ok("INDEXED BY idx_nodes_file_size")
    } else {
        Ok("")
    }
}

/// Build the scope prefix (CTE) and the scope predicate for descendants of
/// `scope`. Returns `(cte_sql, cte_params)`; the predicate goes into `w`.
fn apply_scope(
    scope: Option<NodeId>,
    aggregates_ready: bool,
    w: &mut Where,
) -> (String, Vec<Value>) {
    match scope {
        Some(id) => {
            w.push("n.parent_id IN (SELECT id FROM sub)", []);
            (
                subtree_cte(aggregates_ready).to_string(),
                vec![Value::Integer(id.0)],
            )
        }
        None => (String::new(), Vec::new()),
    }
}

/// True when the filter cannot possibly match a directory row.
///
/// Two independent proofs:
///
/// * an `object_types` list that does not name `Directory`;
/// * a non-empty `extensions` list — [`crate::db::extension_of`] returns `None`
///   for every directory, so `extension IN (...)` never matches one.
///
/// Both let the caller state `n.object_type <> 1` as a *redundant* conjunct,
/// which is what actually unlocks the partial secondary indexes (see
/// [`apply_filter`]), and let the page be sorted on the row's own size columns
/// instead of `COALESCE(rollup, own)`.
fn filter_is_files_only(filter: &NodeFilter) -> bool {
    if !filter.extensions.is_empty() {
        return true;
    }
    !filter.object_types.is_empty() && !filter.object_types.contains(&ObjectType::Directory)
}

/// `fts_ready` is `scan_metadata.fts_ready`: finalize has rebuilt `nodes_fts`
/// at schema 3 or later. While it is false (running scan, or a schema-2
/// database migrated but not re-finalized) the trigram table is empty and
/// substring filters stay on the full-table `LIKE` scan.
fn apply_filter(filter: &NodeFilter, fts_ready: bool, w: &mut Where) -> AppResult<()> {
    // Every secondary index is partial on `WHERE object_type <> 1`. SQLite will
    // only use one if it can *prove* the query implies that predicate, and it
    // cannot prove it from `+n.object_type IN (?)` — the unary `+` below is
    // opaque to the proof, and an `IN` list would not establish it anyway. So
    // when the filter is provably files-only, say `object_type <> 1` outright.
    // The term is redundant for correctness and decisive for the planner
    // (2M-row fixture, ADR-003):
    //
    //   extension = 'pdf', sort size desc, page 1   180.5 ms -> 0.1 ms
    //   owner + modified_before, sort mtime desc    195.9 ms -> 0.1 ms
    //
    // It costs one extra predicate per row on shapes that gain no index
    // (whole-table sorts: 213.8 ms -> 222.8 ms, ~4%).
    if filter_is_files_only(filter) {
        w.push("n.object_type <> 1", []);
    }
    // Substring filters. On a finalized schema-3 database the trigram index
    // narrows the candidate rows (`n.id IN (...)` is a primary-key probe per
    // candidate); the `LIKE` predicate is kept in both branches so the result
    // rows are the same whichever branch ran (see `fts_query`). 2M-row
    // fixture, ADR-003 revision 2026-08-29, for the measurements.
    if let Some(text) = non_empty(&filter.path_contains) {
        if fts_ready && fts_can_serve(text) {
            w.push(
                "n.id IN (SELECT rowid FROM nodes_fts WHERE nodes_fts MATCH ?)",
                [Value::Text(fts_query("display_path", text))],
            );
        }
        w.push(
            "n.display_path LIKE ? ESCAPE '!'",
            [Value::Text(format!("%{}%", like_escape(text)))],
        );
    }
    if let Some(text) = non_empty(&filter.path_starts_with) {
        w.push(
            "n.display_path LIKE ? ESCAPE '!'",
            [Value::Text(format!("{}%", like_escape(text)))],
        );
    }
    if let Some(text) = non_empty(&filter.name_contains) {
        if fts_ready && fts_can_serve(text) {
            w.push(
                "n.id IN (SELECT rowid FROM nodes_fts WHERE nodes_fts MATCH ?)",
                [Value::Text(fts_query("name", text))],
            );
        }
        w.push(
            "n.name LIKE ? ESCAPE '!'",
            [Value::Text(format!("%{}%", like_escape(text)))],
        );
    }
    if !filter.extensions.is_empty() {
        if filter.extensions.len() > 200 {
            return Err(AppError::validation(
                "FILTER_TOO_MANY_EXTENSIONS",
                "At most 200 extensions may be filtered at once",
            ));
        }
        let mut with_ext: Vec<Value> = Vec::new();
        let mut none = false;
        for ext in &filter.extensions {
            let ext = ext.trim().trim_start_matches('.').to_lowercase();
            if ext.is_empty() {
                none = true;
            } else {
                with_ext.push(Value::Text(ext));
            }
        }
        let mut parts = Vec::new();
        if !with_ext.is_empty() {
            let marks = vec!["?"; with_ext.len()].join(", ");
            parts.push(format!("n.extension IN ({marks})"));
        }
        if none {
            parts.push("(n.extension IS NULL AND n.object_type <> 1)".to_string());
        }
        w.push(&format!("({})", parts.join(" OR ")), with_ext);
    }
    if !filter.object_types.is_empty() {
        // Dedupe: the list comes from IPC and must not inflate the SQL text.
        let mut types: Vec<i64> = filter.object_types.iter().map(|t| t.to_db()).collect();
        types.sort_unstable();
        types.dedup();
        let marks = vec!["?"; types.len()].join(", ");
        // Unary `+` keeps the planner off `idx_nodes_type_depth`: probing that
        // index for ~2M file rows costs 1.5 s of rowid lookups, a plain scan
        // (or the parent-index scope probe) 0.25 s.
        w.push(
            &format!("+n.object_type IN ({marks})"),
            types.into_iter().map(Value::Integer),
        );
    }
    if let Some(v) = filter.min_logical_size {
        w.push("n.logical_size >= ?", [Value::Integer(to_i64(v))]);
    }
    if let Some(v) = filter.max_logical_size {
        w.push("n.logical_size <= ?", [Value::Integer(to_i64(v))]);
    }
    if let Some(v) = filter.min_allocated_size {
        w.push("n.allocated_size >= ?", [Value::Integer(to_i64(v))]);
    }
    if let Some(v) = filter.max_allocated_size {
        w.push("n.allocated_size <= ?", [Value::Integer(to_i64(v))]);
    }
    if let Some(v) = filter.modified_after {
        w.push("n.modified_at >= ?", [Value::Integer(v)]);
    }
    if let Some(v) = filter.modified_before {
        w.push("n.modified_at < ?", [Value::Integer(v)]);
    }
    if let Some(v) = filter.created_after {
        w.push("n.created_at >= ?", [Value::Integer(v)]);
    }
    if let Some(v) = filter.created_before {
        w.push("n.created_at < ?", [Value::Integer(v)]);
    }
    if !filter.owner_sids.is_empty() {
        if filter.owner_sids.len() > 200 {
            return Err(AppError::validation(
                "FILTER_TOO_MANY_OWNERS",
                "At most 200 owners may be filtered at once",
            ));
        }
        let marks = vec!["?"; filter.owner_sids.len()].join(", ");
        w.push(
            &format!("n.owner_sid IN ({marks})"),
            filter.owner_sids.iter().map(|s| Value::Text(s.clone())),
        );
    }
    match filter.has_errors {
        Some(true) => w.push(
            "EXISTS (SELECT 1 FROM scan_errors e WHERE e.node_id = n.id)",
            [],
        ),
        Some(false) => w.push(
            "NOT EXISTS (SELECT 1 FROM scan_errors e WHERE e.node_id = n.id)",
            [],
        ),
        None => {}
    }
    Ok(())
}

fn non_empty(text: &Option<String>) -> Option<&str> {
    text.as_deref().map(str::trim).filter(|t| !t.is_empty())
}

fn clamp_limit(limit: u32) -> u32 {
    limit.clamp(1, MAX_BREAKDOWN_LIMIT)
}

fn query_nodes(conn: &Connection, sql: &str, params: &[Value]) -> AppResult<Vec<NodeEntry>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(params_from_iter(params.iter()), node_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// QueryService implementation
// ---------------------------------------------------------------------------

impl QueryService for SqliteQueryService {
    fn node_ancestry(&self, scan_id: &ScanId, node_id: NodeId) -> AppResult<Vec<NodeEntry>> {
        self.with_db(scan_id, |conn, _meta| {
            // Walk parent pointers upward (each hop is a primary-key lookup),
            // then emit root-first. Bounded by MAX_ANCESTRY_DEPTH.
            let sql = format!(
                "WITH RECURSIVE up(id, parent_id, hop) AS (
                    SELECT id, parent_id, 0 FROM nodes WHERE id = ?1
                    UNION ALL
                    SELECT n2.id, n2.parent_id, up.hop + 1 FROM nodes n2
                    JOIN up ON n2.id = up.parent_id
                    WHERE up.hop < {MAX_ANCESTRY_DEPTH}
                 )
                 SELECT {NODE_COLUMNS} {NODE_FROM} JOIN up ON up.id = n.id ORDER BY up.hop DESC"
            );
            let items = query_nodes(conn, &sql, &[Value::Integer(node_id.0)])?;
            if items.is_empty() {
                return Err(node_not_found(node_id));
            }
            Ok(items)
        })
    }

    fn scope_summary(&self, scan_id: &ScanId, node_id: Option<NodeId>) -> AppResult<ScopeSummary> {
        self.with_db(scan_id, |conn, meta| {
            let partial = meta.is_partial();
            let mut summary = ScopeSummary {
                scan_id: scan_id.clone(),
                node_id,
                file_count: 0,
                folder_count: 0,
                logical_bytes: 0,
                allocated_bytes_known: 0,
                allocated_unknown_count: 0,
                error_count: 0,
                newest_modified_at: None,
                hard_links: HardLinkStats::default(),
                partial,
            };
            if meta.aggregates_ready {
                summary.hard_links = match node_id {
                    None => meta.hard_links,
                    Some(id) => hard_link_stats(conn, Some(id.0))?,
                };
            }
            match (node_id, meta.aggregates_ready) {
                (Some(id), true) => {
                    // Directory: one indexed row. File/reparse: its own values.
                    let row = conn
                        .query_row(
                            "SELECT n.object_type, n.logical_size, n.allocated_size, n.modified_at,
                                    s.file_count, s.folder_count, s.logical_bytes,
                                    s.allocated_bytes_known, s.allocated_unknown_count,
                                    s.error_count, s.newest_modified_at,
                                    (SELECT COUNT(*) FROM scan_errors e WHERE e.node_id = n.id)
                             FROM nodes n LEFT JOIN directory_stats s ON s.node_id = n.id
                             WHERE n.id = ?1",
                            params![id.0],
                            |r| {
                                Ok((
                                    r.get::<_, i64>(0)?,
                                    r.get::<_, i64>(1)?,
                                    r.get::<_, Option<i64>>(2)?,
                                    r.get::<_, Option<i64>>(3)?,
                                    r.get::<_, Option<i64>>(4)?,
                                    r.get::<_, Option<i64>>(5)?,
                                    r.get::<_, Option<i64>>(6)?,
                                    r.get::<_, Option<i64>>(7)?,
                                    r.get::<_, Option<i64>>(8)?,
                                    r.get::<_, Option<i64>>(9)?,
                                    r.get::<_, Option<i64>>(10)?,
                                    r.get::<_, i64>(11)?,
                                ))
                            },
                        )
                        .map_err(|e| match e {
                            rusqlite::Error::QueryReturnedNoRows => node_not_found(id),
                            other => AppError::from(other),
                        })?;
                    if ObjectType::from_db(row.0) == ObjectType::Directory && row.4.is_some() {
                        summary.file_count = to_u64(row.4.unwrap_or(0));
                        summary.folder_count = to_u64(row.5.unwrap_or(0));
                        summary.logical_bytes = to_u64(row.6.unwrap_or(0));
                        summary.allocated_bytes_known = to_u64(row.7.unwrap_or(0));
                        summary.allocated_unknown_count = to_u64(row.8.unwrap_or(0));
                        summary.error_count = to_u64(row.9.unwrap_or(0));
                        summary.newest_modified_at = row.10;
                    } else {
                        summary.file_count = 1;
                        summary.logical_bytes = to_u64(row.1);
                        summary.allocated_bytes_known = row.2.map_or(0, to_u64);
                        summary.allocated_unknown_count = u64::from(row.2.is_none());
                        summary.error_count = to_u64(row.11);
                        summary.newest_modified_at = row.3;
                    }
                }
                (None, true) => {
                    // Whole scan: roots' rollups + top-level files, cheap.
                    let row = conn.query_row(
                        "SELECT
                            COALESCE(SUM(CASE WHEN n.object_type = 1 THEN s.file_count ELSE 1 END), 0),
                            COALESCE(SUM(CASE WHEN n.object_type = 1 THEN s.folder_count + 1 ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN n.object_type = 1 THEN s.logical_bytes ELSE n.logical_size END), 0),
                            COALESCE(SUM(CASE WHEN n.object_type = 1 THEN s.allocated_bytes_known ELSE n.allocated_size END), 0),
                            COALESCE(SUM(CASE WHEN n.object_type = 1 THEN s.allocated_unknown_count
                                              WHEN n.allocated_size IS NULL THEN 1 ELSE 0 END), 0),
                            MAX(CASE WHEN n.object_type = 1 THEN s.newest_modified_at ELSE n.modified_at END)
                         FROM nodes n LEFT JOIN directory_stats s ON s.node_id = n.id
                         WHERE n.parent_id IS NULL",
                        [],
                        |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, i64>(2)?,
                                r.get::<_, i64>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, Option<i64>>(5)?,
                            ))
                        },
                    )?;
                    summary.file_count = to_u64(row.0);
                    summary.folder_count = to_u64(row.1);
                    summary.logical_bytes = to_u64(row.2);
                    summary.allocated_bytes_known = to_u64(row.3);
                    summary.allocated_unknown_count = to_u64(row.4);
                    summary.newest_modified_at = row.5;
                    summary.error_count = meta.error_count;
                }
                (None, false) => {
                    // Running scan, whole-scan scope: the writer keeps these
                    // counters current from throttled progress snapshots, so the
                    // (polled) root summary is O(1) instead of a 2M-row table scan.
                    // Allocated-unknown count and newest mtime are not tracked
                    // until finalize; they read as 0 / None while partial.
                    summary.file_count = meta.file_count;
                    summary.folder_count = meta.folder_count;
                    summary.logical_bytes = meta.logical_bytes;
                    summary.allocated_bytes_known = meta.allocated_bytes;
                    summary.error_count = meta.error_count;
                }
                (scope @ Some(_), false) => {
                    // Partial scan, subtree scope: aggregate live over the subtree.
                    let mut w = Where::default();
                    let (cte, cte_params) = apply_scope(scope, meta.aggregates_ready, &mut w);
                    let mut params = cte_params;
                    params.append(&mut w.params);
                    let sql = format!(
                        "{cte} SELECT
                            COALESCE(SUM(CASE WHEN n.object_type <> 1 THEN 1 ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN n.object_type = 1 THEN 1 ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN n.object_type <> 1 THEN n.logical_size ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN n.object_type <> 1 THEN n.allocated_size ELSE 0 END), 0),
                            COALESCE(SUM(CASE WHEN n.object_type <> 1 AND n.allocated_size IS NULL THEN 1 ELSE 0 END), 0),
                            MAX(CASE WHEN n.object_type <> 1 THEN n.modified_at END)
                         FROM nodes n {}",
                        w.sql()
                    );
                    let row = conn.query_row(&sql, params_from_iter(params.iter()), |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, i64>(4)?,
                            r.get::<_, Option<i64>>(5)?,
                        ))
                    })?;
                    summary.file_count = to_u64(row.0);
                    summary.folder_count = to_u64(row.1);
                    summary.logical_bytes = to_u64(row.2);
                    summary.allocated_bytes_known = to_u64(row.3);
                    summary.allocated_unknown_count = to_u64(row.4);
                    summary.newest_modified_at = row.5;
                    if let Some(id) = scope {
                        let cte = subtree_cte(false);
                        let sql = format!(
                            "{cte} SELECT COUNT(*) FROM scan_errors e
                             WHERE e.node_id = ? OR e.node_id IN
                                (SELECT n.id FROM nodes n WHERE n.parent_id IN (SELECT id FROM sub))"
                        );
                        summary.error_count = conn.query_row(&sql, params![id.0, id.0], |r| {
                            r.get::<_, i64>(0).map(to_u64)
                        })?;
                    }
                }
            }
            Ok(summary)
        })
    }

    fn list_children(
        &self,
        scan_id: &ScanId,
        parent_id: Option<NodeId>,
        sort: SortSpec,
        page: PageRequest,
    ) -> AppResult<Page<NodeEntry>> {
        let page = page.clamped();
        self.with_db(scan_id, |conn, meta| {
            let (predicate, params): (&str, Vec<Value>) = match parent_id {
                Some(id) => ("n.parent_id = ?", vec![Value::Integer(id.0)]),
                None => ("n.parent_id IS NULL", vec![]),
            };
            let total: i64 = conn.query_row(
                &format!("SELECT COUNT(*) FROM nodes n WHERE {predicate}"),
                params_from_iter(params.iter()),
                |r| r.get(0),
            )?;
            let sql = format!(
                "SELECT {NODE_COLUMNS} {NODE_FROM} WHERE {predicate} ORDER BY {} LIMIT ? OFFSET ?",
                order_clause(sort)
            );
            let mut all = params;
            all.push(Value::Integer(i64::from(page.limit)));
            all.push(Value::Integer(to_i64(page.offset)));
            let items = query_nodes(conn, &sql, &all)?;
            Ok(Page {
                items,
                offset: page.offset,
                total: Some(to_u64(total)),
                partial: meta.is_partial(),
            })
        })
    }

    fn largest_files(
        &self,
        scan_id: &ScanId,
        scope: Option<NodeId>,
        limit: u32,
    ) -> AppResult<Breakdown<NodeEntry>> {
        let limit = clamp_limit(limit);
        self.with_db(scan_id, |conn, meta| {
            let mut w = Where::default();
            let (cte, mut params) = apply_scope(scope, meta.aggregates_ready, &mut w);
            w.push("n.object_type <> 1", []);
            params.append(&mut w.params);
            params.push(Value::Integer(i64::from(limit)));
            // Pick the ids from `nodes` alone: `object_type <> 1` above means
            // the LEFT JOIN to `directory_stats` can never match, so carrying
            // it into the ordering phase only buys a wasted rowid probe per
            // candidate row. Hydrate the winning rows afterwards.
            let hint = top_n_size_index_hint(conn, scope, meta)?;
            let sql = format!(
                "{cte} SELECT {NODE_COLUMNS} {NODE_FROM}
                 WHERE n.id IN (SELECT n.id FROM nodes n {hint} {}
                                ORDER BY n.logical_size DESC, n.id ASC LIMIT ?)
                 ORDER BY n.logical_size DESC, n.id ASC",
                w.sql()
            );
            Ok(Breakdown {
                items: query_nodes(conn, &sql, &params)?,
                partial: meta.is_partial(),
            })
        })
    }

    fn search_nodes(&self, scan_id: &ScanId, request: &SearchRequest) -> AppResult<SearchResult> {
        let page = request.page.clamped();
        self.with_db(scan_id, |conn, meta| {
            let mut w = Where::default();
            let (cte, cte_params) = apply_scope(request.filter.scope, meta.aggregates_ready, &mut w);
            apply_filter(&request.filter, meta.fts_ready, &mut w)?;
            let mut params = cte_params;
            params.extend(w.params.iter().cloned());
            let where_sql = w.sql();

            let totals = if request.include_totals {
                let sql = format!(
                    "{cte} SELECT COUNT(*),
                        COALESCE(SUM(CASE WHEN n.object_type <> 1 THEN n.logical_size ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN n.object_type <> 1 THEN n.allocated_size ELSE 0 END), 0),
                        COALESCE(SUM(CASE WHEN n.object_type <> 1 AND n.allocated_size IS NULL THEN 1 ELSE 0 END), 0)
                     FROM nodes n {where_sql}"
                );
                let t = conn.query_row(&sql, params_from_iter(params.iter()), |r| {
                    Ok(SearchTotals {
                        matched: to_u64(r.get(0)?),
                        logical_bytes: to_u64(r.get(1)?),
                        allocated_bytes_known: to_u64(r.get(2)?),
                        allocated_unknown_count: to_u64(r.get(3)?),
                    })
                })?;
                Some(t)
            } else {
                None
            };

            // Two phases: pick the page's ids with the cheapest possible scan
            // (files-only sorts touch `nodes` alone), then hydrate just those
            // rows with their rollups. Ordering is repeated outside so the
            // page comes back in sort order.
            let files_only = filter_is_files_only(&request.filter);
            let order = order_clause_for(request.sort, files_only);
            let pick_from = if files_only {
                "FROM nodes n"
            } else {
                NODE_FROM
            };
            let sql = format!(
                "{cte} SELECT {NODE_COLUMNS} {NODE_FROM}
                 WHERE n.id IN (SELECT n.id {pick_from} {where_sql} ORDER BY {order} LIMIT ? OFFSET ?)
                 ORDER BY {order}"
            );
            params.push(Value::Integer(i64::from(page.limit)));
            params.push(Value::Integer(to_i64(page.offset)));
            let items = query_nodes(conn, &sql, &params)?;
            Ok(SearchResult {
                page: Page {
                    items,
                    offset: page.offset,
                    total: totals.map(|t| t.matched),
                    partial: meta.is_partial(),
                },
                totals,
            })
        })
    }

    fn extension_breakdown(
        &self,
        scan_id: &ScanId,
        scope: Option<NodeId>,
        limit: u32,
    ) -> AppResult<Breakdown<ExtensionStat>> {
        let limit = clamp_limit(limit);
        self.with_db(scan_id, |conn, meta| {
            let mut w = Where::default();
            let (cte, mut params) = apply_scope(scope, meta.aggregates_ready, &mut w);
            w.push("n.object_type <> 1", []);
            params.append(&mut w.params);
            params.push(Value::Integer(i64::from(limit)));
            let hint = files_index_hint(scope, meta.aggregates_ready, "idx_nodes_extension");
            let sql = format!(
                "{cte} SELECT n.extension, COUNT(*), COALESCE(SUM(n.logical_size), 0),
                        COALESCE(SUM(n.allocated_size), 0),
                        COALESCE(SUM(CASE WHEN n.allocated_size IS NULL THEN 1 ELSE 0 END), 0)
                 FROM nodes n {hint} {} GROUP BY n.extension
                 ORDER BY 3 DESC, 2 DESC, n.extension LIMIT ?",
                w.sql()
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), |r| {
                Ok(ExtensionStat {
                    extension: r.get(0)?,
                    file_count: to_u64(r.get(1)?),
                    logical_bytes: to_u64(r.get(2)?),
                    allocated_bytes_known: to_u64(r.get(3)?),
                    allocated_unknown_count: to_u64(r.get(4)?),
                })
            })?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(Breakdown {
                items,
                partial: meta.is_partial(),
            })
        })
    }

    fn age_breakdown(
        &self,
        scan_id: &ScanId,
        request: &AgeBreakdownRequest,
    ) -> AppResult<AgeBreakdown> {
        let mut thresholds: Vec<u32> = if request.thresholds_days.is_empty() {
            DEFAULT_AGE_THRESHOLDS_DAYS.to_vec()
        } else {
            request.thresholds_days.clone()
        };
        thresholds.sort_unstable();
        thresholds.dedup();
        if thresholds.len() > 12 || thresholds.first() == Some(&0) {
            return Err(AppError::validation(
                "AGE_THRESHOLDS_INVALID",
                "Provide 1-12 distinct thresholds greater than zero days",
            ));
        }
        self.with_db(scan_id, |conn, meta| {
            let mut w = Where::default();
            let (cte, cte_params) = apply_scope(request.scope, meta.aggregates_ready, &mut w);
            w.push("n.object_type <> 1", []);
            // Bucket expression: -1 unknown, 0 newest ... k oldest.
            //
            // The cutoffs are *bound*, not interpolated. They are derived from
            // `request.now`, so interpolating them made the SQL text different
            // on every call and `prepare_cached` below missed every time —
            // and, worse, each miss inserted another one-shot statement into a
            // fixed-size cache shared with every other query on the connection.
            // The bucket count still shapes the text, and there are at most 12.
            let mut case = String::from("CASE WHEN n.modified_at IS NULL THEN -1");
            for i in 0..thresholds.len() {
                case.push_str(&format!(" WHEN n.modified_at >= ? THEN {i}"));
            }
            case.push_str(&format!(" ELSE {} END", thresholds.len()));
            // Positional binding follows the SQL *text*: the CTE's placeholder
            // (WITH ...) precedes the CASE arms in the SELECT list, which in
            // turn precede anything the WHERE clause contributes.
            let mut params = cte_params;
            params.extend(thresholds.iter().map(|days| {
                Value::Integer(
                    request
                        .now
                        .saturating_sub(i64::from(*days).saturating_mul(DAY_MS)),
                )
            }));
            params.append(&mut w.params);
            let hint = files_index_hint(request.scope, meta.aggregates_ready, "idx_nodes_modified");
            let sql = format!(
                "{cte} SELECT {case} AS bucket, COUNT(*), COALESCE(SUM(n.logical_size), 0),
                        COALESCE(SUM(n.allocated_size), 0),
                        COALESCE(SUM(CASE WHEN n.allocated_size IS NULL THEN 1 ELSE 0 END), 0)
                 FROM nodes n {hint} {} GROUP BY bucket",
                w.sql()
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    to_u64(r.get(1)?),
                    to_u64(r.get(2)?),
                    to_u64(r.get(3)?),
                    to_u64(r.get(4)?),
                ))
            })?;
            let mut buckets: Vec<AgeBucket> = (0..=thresholds.len())
                .map(|i| AgeBucket {
                    min_age_days: if i == 0 { 0 } else { thresholds[i - 1] },
                    max_age_days: thresholds.get(i).copied(),
                    file_count: 0,
                    logical_bytes: 0,
                    allocated_bytes_known: 0,
                    allocated_unknown_count: 0,
                })
                .collect();
            let mut unknown = (0u64, 0u64);
            for row in rows {
                let (bucket, count, logical, alloc, unknown_alloc) = row?;
                if bucket < 0 {
                    unknown = (count, logical);
                } else if let Some(b) = buckets.get_mut(bucket as usize) {
                    b.file_count = count;
                    b.logical_bytes = logical;
                    b.allocated_bytes_known = alloc;
                    b.allocated_unknown_count = unknown_alloc;
                }
            }
            Ok(AgeBreakdown {
                buckets,
                unknown_file_count: unknown.0,
                unknown_logical_bytes: unknown.1,
                partial: meta.is_partial(),
            })
        })
    }

    fn owner_breakdown(
        &self,
        scan_id: &ScanId,
        request: &OwnerBreakdownRequest,
    ) -> AppResult<Breakdown<OwnerStat>> {
        let limit = clamp_limit(request.limit);
        let stale_cutoff = request
            .now
            .saturating_sub(i64::from(request.stale_after_days).saturating_mul(DAY_MS));
        self.with_db(scan_id, |conn, meta| {
            let mut w = Where::default();
            let (cte, mut params) = apply_scope(request.scope, meta.aggregates_ready, &mut w);
            w.push("n.object_type <> 1", []);
            params.append(&mut w.params);
            params.push(Value::Integer(stale_cutoff));
            params.push(Value::Integer(stale_cutoff));
            params.push(Value::Integer(i64::from(limit)));
            let hint = files_index_hint(request.scope, meta.aggregates_ready, "idx_nodes_owner");
            // Names come from the per-scan SID cache (`owner_names`, filled by
            // the enrichment pass); joining after the GROUP BY keeps the
            // aggregate on the covering index and touches one row per owner.
            let sql = format!(
                "{cte} SELECT g.owner_sid, g.n, g.logical, g.alloc, g.alloc_unknown,
                        g.stale_logical, g.stale_n, o.account
                 FROM (
                    SELECT n.owner_sid AS owner_sid, COUNT(*) AS n,
                        COALESCE(SUM(n.logical_size), 0) AS logical,
                        COALESCE(SUM(n.allocated_size), 0) AS alloc,
                        COALESCE(SUM(CASE WHEN n.allocated_size IS NULL THEN 1 ELSE 0 END), 0) AS alloc_unknown,
                        COALESCE(SUM(CASE WHEN n.modified_at < ? THEN n.logical_size ELSE 0 END), 0) AS stale_logical,
                        COALESCE(SUM(CASE WHEN n.modified_at < ? THEN 1 ELSE 0 END), 0) AS stale_n
                    FROM nodes n {hint} {} GROUP BY n.owner_sid
                    ORDER BY 3 DESC, 2 DESC, n.owner_sid LIMIT ?
                 ) g LEFT JOIN owner_names o ON o.sid = g.owner_sid
                 ORDER BY g.logical DESC, g.n DESC, g.owner_sid",
                w.sql()
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let rows = stmt.query_map(params_from_iter(params.iter()), |r| {
                Ok(OwnerStat {
                    owner_sid: r.get(0)?,
                    file_count: to_u64(r.get(1)?),
                    logical_bytes: to_u64(r.get(2)?),
                    allocated_bytes_known: to_u64(r.get(3)?),
                    allocated_unknown_count: to_u64(r.get(4)?),
                    stale_logical_bytes: to_u64(r.get(5)?),
                    stale_file_count: to_u64(r.get(6)?),
                    owner_name: r.get(7)?,
                })
            })?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(Breakdown {
                items,
                partial: meta.is_partial(),
            })
        })
    }

    fn scan_errors(&self, scan_id: &ScanId, page: PageRequest) -> AppResult<Page<ScanErrorEntry>> {
        let page = page.clamped();
        self.with_db(scan_id, |conn, meta| {
            let total: i64 =
                conn.query_row("SELECT COUNT(*) FROM scan_errors", [], |r| r.get(0))?;
            let mut stmt = conn.prepare_cached(
                "SELECT id, node_id, path, phase, os_code, message FROM scan_errors
                 ORDER BY id LIMIT ?1 OFFSET ?2",
            )?;
            let rows = stmt.query_map(params![page.limit, to_i64(page.offset)], |r| {
                Ok(ScanErrorEntry {
                    error_id: r.get(0)?,
                    node_id: r.get::<_, Option<i64>>(1)?.map(NodeId),
                    path: r.get(2)?,
                    phase: r.get(3)?,
                    os_code: r.get(4)?,
                    message: r.get(5)?,
                })
            })?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row?);
            }
            Ok(Page {
                items,
                offset: page.offset,
                total: Some(to_u64(total)),
                partial: meta.is_partial(),
            })
        })
    }
}

fn node_not_found(id: NodeId) -> AppError {
    AppError::validation(
        "NODE_NOT_FOUND",
        format!("Node {id} does not exist in this scan"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_escaping() {
        assert_eq!(like_escape("100%_done!"), "100!%!_done!!");
        assert_eq!(like_escape("C:\\Users"), "C:\\Users");
    }

    #[test]
    fn fts_query_is_the_anded_column_qualified_trigrams_with_quotes_doubled() {
        assert_eq!(fts_query("name", "rep"), "name:\"rep\"");
        assert_eq!(
            fts_query("name", "report"),
            "name:\"rep\" AND name:\"epo\" AND name:\"por\" AND name:\"ort\""
        );
        // Only `"` is special inside an FTS5 string; LIKE's specials are not.
        assert_eq!(
            fts_query("name", "a\"%_!"),
            "name:\"a\"\"%\" AND name:\"\"\"%_\" AND name:\"%_!\""
        );
        // Trigrams are counted in characters, and repeats are sent once.
        assert_eq!(fts_query("display_path", "ééé"), "display_path:\"ééé\"");
        assert_eq!(fts_query("name", "aaaa"), "name:\"aaa\"");
    }

    #[test]
    fn terms_shorter_than_a_trigram_stay_on_like() {
        assert!(!fts_can_serve(""));
        assert!(!fts_can_serve("ab"));
        assert!(fts_can_serve("abc"));
        // Characters, not bytes: three non-ASCII chars are one trigram.
        assert!(!fts_can_serve("éé"));
        assert!(fts_can_serve("ééé"));
    }

    #[test]
    fn substring_filters_use_the_index_only_when_ready_and_long_enough() {
        let filter = NodeFilter {
            name_contains: Some("report".into()),
            path_contains: Some("ab".into()),
            ..NodeFilter::default()
        };
        let mut ready = Where::default();
        assert!(apply_filter(&filter, true, &mut ready).is_ok());
        let sql = ready.sql();
        assert_eq!(sql.matches("nodes_fts MATCH").count(), 1, "{sql}");
        assert!(sql.contains("n.name LIKE ? ESCAPE '!'"), "{sql}");
        assert!(sql.contains("n.display_path LIKE ? ESCAPE '!'"), "{sql}");
        assert_eq!(
            ready.params,
            vec![
                Value::Text("%ab%".into()),
                Value::Text(fts_query("name", "report")),
                Value::Text("%report%".into()),
            ]
        );

        let mut not_ready = Where::default();
        assert!(apply_filter(&filter, false, &mut not_ready).is_ok());
        assert!(
            !not_ready.sql().contains("nodes_fts"),
            "{}",
            not_ready.sql()
        );
        assert_eq!(
            not_ready.params,
            vec![Value::Text("%ab%".into()), Value::Text("%report%".into()),]
        );
    }

    #[test]
    fn order_clause_is_stable() {
        let sql = order_clause(SortSpec::default());
        assert!(sql.starts_with("COALESCE(s.logical_bytes, n.logical_size) DESC"));
        assert!(sql.ends_with("n.id ASC"));
    }

    #[test]
    fn files_only_sorts_use_row_columns_so_the_pick_query_needs_no_join() {
        let files = order_clause_for(SortSpec::default(), true);
        assert!(files.starts_with("n.logical_size DESC"));
        assert!(!files.contains("s."));
        let alloc = order_clause_for(
            SortSpec {
                key: NodeSortKey::AllocatedSize,
                direction: SortDirection::Asc,
            },
            true,
        );
        assert_eq!(
            alloc,
            "n.allocated_size IS NULL ASC, n.allocated_size ASC, n.name COLLATE NOCASE ASC"
        );
        let mixed = order_clause_for(SortSpec::default(), false);
        assert!(mixed.contains("COALESCE(s.logical_bytes, n.logical_size)"));
    }

    #[test]
    fn timestamp_sorts_put_unknown_values_last_in_both_directions() {
        for (key, col) in [
            (NodeSortKey::ModifiedAt, "n.modified_at"),
            (NodeSortKey::CreatedAt, "n.created_at"),
        ] {
            let asc = order_clause(SortSpec {
                key,
                direction: SortDirection::Asc,
            });
            assert_eq!(
                asc,
                format!("{col} ASC NULLS LAST, n.name COLLATE NOCASE ASC, n.id ASC")
            );
            // files_only must not change the timestamp term (it only affects size columns).
            let desc = order_clause_for(
                SortSpec {
                    key,
                    direction: SortDirection::Desc,
                },
                true,
            );
            assert_eq!(
                desc,
                format!("{col} DESC NULLS LAST, n.name COLLATE NOCASE ASC, n.id ASC")
            );
        }
    }
}
