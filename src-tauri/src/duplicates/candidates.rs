//! Stage A: candidate grouping by logical size (ARCHITECTURE.md §15).
//!
//! Two passes over each scope's scan database, both bounded:
//!
//! 1. a `size -> count` histogram, merged across every scope into the run
//!    database. Sizes only one file has are dropped — nothing to compare;
//! 2. the files in the surviving size classes, written out as candidate rows.
//!
//! The histogram lives in SQLite rather than a map so a 2M-file, multi-scope
//! run stays inside a bounded working set. No file is opened here: stage A is
//! pure metadata, and reading contents needs the user's explicit start.
//!
//! Both passes stream: every buffer below is capped by a named bound and
//! flushed when it fills, so a single crowded size class — a million files that
//! happen to share a length — costs a batch, not a copy of itself.

use rusqlite::types::Value;
use rusqlite::Connection;

use crate::db::ScanDb;
use crate::domain::{CancellationToken, NodeId, ObjectType, ScanId};
use crate::error::AppResult;

use super::store::{CandidateRow, DuplicateRunDb};

/// How many size classes go into one `IN (...)` lookup. Bounds the SQL text and
/// the parameter list only: the *rows* those sizes match are streamed out in
/// `batch_size` chunks and never all held (see [`collect_candidates`]).
const SIZE_CHUNK: usize = 500;
/// Histogram rows buffered before a transaction.
const HISTOGRAM_CHUNK: usize = 4_000;

/// A resolved scope: which scan, which subtree, and how to rebuild the
/// long-path form of a file inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeInput {
    pub scan_id: ScanId,
    pub node_id: Option<NodeId>,
    pub display_path: String,
    pub root_display_path: String,
    pub root_internal_path: String,
    /// Volume identity if the scan recorded one; namespaces `file_identity`.
    pub volume: String,
    pub network: bool,
    /// `directory_stats` exists, so the subtree walk can use its index.
    pub aggregates_ready: bool,
}

/// Number of candidates found and the bytes they account for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CandidateTally {
    pub files: u64,
    pub bytes: u64,
}

/// Pass 1 for one scope: merge its size histogram into the run.
pub fn collect_size_histogram(
    run: &mut DuplicateRunDb,
    scan: &ScanDb,
    scope: &ScopeInput,
    min_size_bytes: u64,
    cancel: &CancellationToken,
) -> AppResult<()> {
    let (sql, params) = histogram_sql(scope, min_size_bytes);
    let conn = scan.connection();
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
    let mut buffer: Vec<(u64, u64)> = Vec::with_capacity(HISTOGRAM_CHUNK);
    while let Some(row) = rows.next()? {
        if cancel.is_cancelled() {
            return Ok(());
        }
        buffer.push((to_u64(row.get(0)?), to_u64(row.get(1)?)));
        if buffer.len() >= HISTOGRAM_CHUNK {
            run.add_size_counts(&buffer)?;
            buffer.clear();
        }
    }
    if !buffer.is_empty() {
        run.add_size_counts(&buffer)?;
    }
    Ok(())
}

/// Pass 2 for one scope: write the files whose size collides with another
/// file's, anywhere in the run.
///
/// Memory is bounded by `batch_size` candidate rows at a time, independently of
/// how crowded any one size class is.
pub fn collect_candidates(
    run: &mut DuplicateRunDb,
    scan: &ScanDb,
    scope: &ScopeInput,
    batch_size: usize,
    cancel: &CancellationToken,
) -> AppResult<CandidateTally> {
    let mut tally = CandidateTally::default();
    let mut after = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Ok(tally);
        }
        let sizes = run.colliding_sizes(after, SIZE_CHUNK)?;
        let Some(last) = sizes.last().copied() else {
            return Ok(tally);
        };
        after = last;
        stream_candidates(run, scan, scope, &sizes, batch_size, cancel, &mut tally)?;
    }
}

/// Read the files in `sizes` from the scan database and write them into the run
/// database `batch_size` rows at a time.
///
/// The rows are never all resident. Materialising a whole `SIZE_CHUNK` of size
/// classes before the first insert made the working set proportional to the
/// largest size class in the scan — one million identically-sized files meant
/// one million `CandidateRow`s, each carrying an owned display path *and* an
/// owned internal path — while the scan pipeline next door has bounded its
/// in-flight records since Phase 00. `batch_size` is the same knob the inserts
/// already used (`DuplicateResourceConfig::batch_size`, clamped 100..=10_000 by
/// `validated()`), so the bound is explicit and configurable rather than
/// emergent.
#[allow(clippy::too_many_arguments)]
fn stream_candidates(
    run: &mut DuplicateRunDb,
    scan: &ScanDb,
    scope: &ScopeInput,
    sizes: &[u64],
    batch_size: usize,
    cancel: &CancellationToken,
    tally: &mut CandidateTally,
) -> AppResult<()> {
    let batch_size = batch_size.max(1);
    let mut params: Vec<Value> = Vec::with_capacity(sizes.len() + 1);
    let where_scope = match scope.node_id {
        Some(node_id) => {
            params.push(Value::Integer(node_id.0));
            " AND n.parent_id IN (SELECT id FROM sub)"
        }
        None => "",
    };
    // Explicit indexes: mixing `?` with `?1` makes the numbering depend on
    // textual order, which is not something a SQL string should encode.
    let placeholders = numbered_placeholders(params.len() + 1, sizes.len());
    for size in sizes {
        params.push(Value::Integer(i64::try_from(*size).unwrap_or(i64::MAX)));
    }
    let cte = match scope.node_id {
        Some(_) if scope.aggregates_ready => SUBTREE_CTE_INDEXED,
        Some(_) => SUBTREE_CTE_UNINDEXED,
        None => "",
    };
    let sql = format!(
        "{cte} SELECT n.id, n.display_path, n.logical_size, n.modified_at, n.owner_sid,
                n.file_identity
         FROM nodes n
         WHERE n.object_type = {file} AND n.logical_size IN ({placeholders}){where_scope}",
        file = ObjectType::File.to_db(),
    );
    let conn: &Connection = scan.connection();
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(rusqlite::params_from_iter(params))?;
    let mut buffer: Vec<CandidateRow> = Vec::with_capacity(batch_size);
    while let Some(row) = rows.next()? {
        if cancel.is_cancelled() {
            // Keep what has been read: a cancelled run stays inspectable.
            break;
        }
        buffer.push(candidate_row(scope, row)?);
        if buffer.len() >= batch_size {
            write_batch(run, &mut buffer, tally)?;
        }
    }
    write_batch(run, &mut buffer, tally)
}

/// Commit one buffered batch and account for it, then empty the buffer so its
/// allocation is reused for the next one.
fn write_batch(
    run: &mut DuplicateRunDb,
    buffer: &mut Vec<CandidateRow>,
    tally: &mut CandidateTally,
) -> AppResult<()> {
    if buffer.is_empty() {
        return Ok(());
    }
    run.insert_candidates(buffer)?;
    for row in buffer.iter() {
        tally.files += 1;
        tally.bytes = tally.bytes.saturating_add(row.size);
    }
    buffer.clear();
    Ok(())
}

fn candidate_row(scope: &ScopeInput, row: &rusqlite::Row<'_>) -> rusqlite::Result<CandidateRow> {
    let display_path: String = row.get(1)?;
    let identity: Option<Vec<u8>> = row.get(5)?;
    Ok(CandidateRow {
        scan_id: scope.scan_id.clone(),
        node_id: NodeId(row.get(0)?),
        size: to_u64(row.get(2)?),
        internal_path: internal_path_for(scope, &display_path),
        display_path,
        modified_at: row.get(3)?,
        owner_sid: row.get(4)?,
        identity_key: identity.map(|id| identity_key(&scope.volume, &id)),
        network: scope.network,
    })
}

fn histogram_sql(scope: &ScopeInput, min_size_bytes: u64) -> (String, Vec<Value>) {
    let min = Value::Integer(i64::try_from(min_size_bytes).unwrap_or(i64::MAX));
    match scope.node_id {
        Some(node_id) => {
            let cte = if scope.aggregates_ready {
                SUBTREE_CTE_INDEXED
            } else {
                SUBTREE_CTE_UNINDEXED
            };
            (
                format!(
                    "{cte} SELECT n.logical_size, COUNT(*) FROM nodes n
                     WHERE n.object_type = {file} AND n.logical_size >= ?2
                       AND (n.parent_id IN (SELECT id FROM sub) OR n.id = ?1)
                     GROUP BY n.logical_size",
                    file = ObjectType::File.to_db(),
                ),
                vec![Value::Integer(node_id.0), min],
            )
        }
        None => (
            format!(
                "SELECT logical_size, COUNT(*) FROM nodes
                 WHERE object_type = {file} AND logical_size >= ?1
                 GROUP BY logical_size",
                file = ObjectType::File.to_db(),
            ),
            vec![min],
        ),
    }
}

/// Same shape as the query service's walk: recursion only visits directories,
/// and the unary `+` keeps the planner off `idx_nodes_type_depth` while a scan
/// has no secondary indexes yet (ADR-003).
const SUBTREE_CTE_INDEXED: &str = "WITH RECURSIVE sub(id) AS (
    SELECT ?1 UNION ALL
    SELECT n2.id FROM nodes n2 JOIN sub ON n2.parent_id = sub.id WHERE n2.object_type = 1
)";
const SUBTREE_CTE_UNINDEXED: &str = "WITH RECURSIVE sub(id) AS (
    SELECT ?1 UNION ALL
    SELECT n2.id FROM nodes n2 JOIN sub ON n2.parent_id = sub.id WHERE +n2.object_type = 1
)";

/// Rebuild the long-path form the hasher opens. The scan stored the display
/// path; the root pair tells us how to map it back.
pub fn internal_path_for(scope: &ScopeInput, display_path: &str) -> String {
    if scope.root_internal_path == scope.root_display_path {
        return display_path.to_string();
    }
    match display_path.strip_prefix(&scope.root_display_path) {
        Some(suffix) => format!("{}{suffix}", scope.root_internal_path),
        // A path outside the recorded root should be impossible; opening the
        // display path is still safer than fabricating a prefix.
        None => display_path.to_string(),
    }
}

/// `file_identity` is only unique within a volume, so namespace it.
fn identity_key(volume: &str, identity: &[u8]) -> String {
    let mut key = String::with_capacity(volume.len() + 1 + identity.len() * 2);
    key.push_str(volume);
    key.push(':');
    for byte in identity {
        key.push_str(&format!("{byte:02x}"));
    }
    key
}

/// `?start, ?start+1, ...` — `count` bound parameters starting at `start`.
fn numbered_placeholders(start: usize, count: usize) -> String {
    let mut out = String::with_capacity(count * 4);
    for i in 0..count {
        if i > 0 {
            out.push(',');
        }
        out.push('?');
        out.push_str(&(start + i).to_string());
    }
    out
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn scope(root_display: &str, root_internal: &str) -> ScopeInput {
        ScopeInput {
            scan_id: ScanId::new("s1"),
            node_id: None,
            display_path: root_display.to_string(),
            root_display_path: root_display.to_string(),
            root_internal_path: root_internal.to_string(),
            volume: "vol".into(),
            network: false,
            aggregates_ready: true,
        }
    }

    #[test]
    fn internal_paths_are_rebuilt_from_the_recorded_root() {
        let s = scope("D:\\Data", "\\\\?\\D:\\Data");
        assert_eq!(
            internal_path_for(&s, "D:\\Data\\sub\\a.txt"),
            "\\\\?\\D:\\Data\\sub\\a.txt"
        );
        assert_eq!(internal_path_for(&s, "D:\\Data"), "\\\\?\\D:\\Data");
        // Outside the root: use what we were given rather than invent a prefix.
        assert_eq!(internal_path_for(&s, "E:\\Other\\a"), "E:\\Other\\a");
        // Identical roots (the POSIX fixtures) need no rewriting.
        let same = scope("/tmp/fixture", "/tmp/fixture");
        assert_eq!(
            internal_path_for(&same, "/tmp/fixture/a.bin"),
            "/tmp/fixture/a.bin"
        );
    }

    #[test]
    fn identity_keys_are_namespaced_by_volume() {
        assert_eq!(identity_key("vol-a", &[0x01, 0xff]), "vol-a:01ff");
        assert_ne!(
            identity_key("vol-a", &[0x01]),
            identity_key("vol-b", &[0x01])
        );
    }

    #[test]
    fn placeholders_are_numbered_from_the_given_offset() {
        assert_eq!(numbered_placeholders(1, 1), "?1");
        assert_eq!(numbered_placeholders(2, 3), "?2,?3,?4");
    }

    #[test]
    fn subtree_scoping_selects_the_indexed_walk_only_when_finalized() {
        let mut s = scope("D:\\Data", "\\\\?\\D:\\Data");
        s.node_id = Some(NodeId(7));
        let (sql, params) = histogram_sql(&s, 1);
        assert!(sql.contains("n2.object_type = 1"));
        assert_eq!(params.len(), 2);
        s.aggregates_ready = false;
        let (sql, _) = histogram_sql(&s, 1);
        assert!(sql.contains("+n2.object_type = 1"));
        // Whole-scan scopes need no recursion at all.
        s.node_id = None;
        let (sql, params) = histogram_sql(&s, 1);
        assert!(!sql.contains("RECURSIVE"));
        assert_eq!(params.len(), 1);
    }
}
