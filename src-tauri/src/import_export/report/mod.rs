//! Report dataset paging and disclosure metadata shared by the CSV and XLSX
//! writers (ADR-012 decisions 6, 8, 9; PRD FR-1004/FR-1005).
//!
//! Both writers stream: they page through [`QueryService`] in
//! `MAX_PAGE_SIZE`-sized batches (or, for the bounded breakdown datasets, one
//! call capped at `MAX_BREAKDOWN_LIMIT`) and write each batch before fetching
//! the next, so a multi-million-row Files export never holds more than one
//! page of rows in memory (CLAUDE.md invariant 4). This module owns the
//! dataset-agnostic parts -- paging, row shape, disclosure text -- and leaves
//! format-specific cell writing to [`csv`] and [`xlsx`].
//!
//! # Disclosure ordering (FR-1005)
//!
//! Both formats must show scan root, scan time, partial/completed state,
//! size mode and active filters *before* the data (CSV: a comment preamble;
//! XLSX: a dedicated first sheet). [`DatasetCursor::new`] fetches enough to
//! answer all of that -- the first page for Files/Errors (with totals), or
//! the whole result for the bounded breakdown datasets -- before any row is
//! written, so both writers have a complete [`ReportMeta`] up front.

pub mod csv;
pub mod xlsx;

use std::path::{Path, PathBuf};

use crate::domain::{AgeBucket, CancellationToken, ExtensionStat, ObjectType, OwnerStat};
use crate::error::{AppError, AppResult, ErrorCategory};
use crate::import_export::api::{ReportDataset, ReportScope, SizeMode};
use crate::query::{
    AgeBreakdownRequest, NodeEntry, OwnerBreakdownRequest, PageRequest, QueryService,
    ScanErrorEntry, SearchRequest, MAX_BREAKDOWN_LIMIT, MAX_PAGE_SIZE,
};

/// Public entry point used by the job orchestrator (`import_export::service`,
/// out of scope for this file). Streams `scope`'s dataset to `dest` as CSV.
pub fn export_csv(
    query: &dyn QueryService,
    scope: &ReportScope,
    dest: &Path,
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> AppResult<u64> {
    csv::write(query, scope, dest, cancel, on_progress)
}

/// Public entry point used by the job orchestrator. Streams `scope`'s
/// dataset to `dest` as XLSX.
pub fn export_xlsx(
    query: &dyn QueryService,
    scope: &ReportScope,
    dest: &Path,
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> AppResult<u64> {
    xlsx::write(query, scope, dest, cancel, on_progress)
}

// ---------------------------------------------------------------------------
// Column / cell model shared by both writers
// ---------------------------------------------------------------------------

/// How a column's values should be rendered. CSV mostly ignores this (every
/// cell goes through the same neutralise-then-quote path); XLSX uses it to
/// pick a sensible column width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    /// Untrusted scan-derived text (names, paths, owners, messages).
    Text,
    Number,
    /// A byte count -- same handling as `Number`, kept distinct so widths
    /// (and, in principle, formats) can differ.
    Bytes,
    /// Unix-millisecond timestamp; a `None` cell renders empty, never `0`.
    Timestamp,
}

pub struct ReportColumn {
    pub header: &'static str,
    pub kind: ColumnKind,
}

fn col(header: &'static str, kind: ColumnKind) -> ReportColumn {
    ReportColumn { header, kind }
}

/// One cell, already extracted from the domain row and stripped of anything
/// format-specific. `Number(None)` / `Timestamp(None)` mean "no value" and
/// must render as an empty cell, never a substituted `0` (ARCHITECTURE.md
/// §13: allocated size is never faked from logical size).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportCell {
    Text(String),
    Number(Option<i64>),
    /// Unix milliseconds.
    Timestamp(Option<i64>),
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// Column headers for `dataset`, in the same order [`row_cells`] emits
/// values. Shared by both writers so header text/order can never drift
/// between formats.
pub fn columns_for(dataset: ReportDataset, size_mode: SizeMode) -> Vec<ReportColumn> {
    let size_header = match size_mode {
        SizeMode::Logical => "Logical size (bytes)",
        SizeMode::Allocated => "Allocated size (bytes)",
    };
    match dataset {
        ReportDataset::Files => vec![
            col("Name", ColumnKind::Text),
            col("Path", ColumnKind::Text),
            col("Type", ColumnKind::Text),
            col(size_header, ColumnKind::Bytes),
            col("Extension", ColumnKind::Text),
            col("Modified", ColumnKind::Timestamp),
            col("Created", ColumnKind::Timestamp),
            col("Owner SID", ColumnKind::Text),
            col("Errors", ColumnKind::Number),
        ],
        ReportDataset::Extensions => vec![
            col("Extension", ColumnKind::Text),
            col("File count", ColumnKind::Number),
            col(size_header, ColumnKind::Bytes),
            col("Allocated size unavailable (files)", ColumnKind::Number),
        ],
        ReportDataset::Ages => vec![
            col("Age bucket", ColumnKind::Text),
            col("File count", ColumnKind::Number),
            col(size_header, ColumnKind::Bytes),
            col("Allocated size unavailable (files)", ColumnKind::Number),
        ],
        ReportDataset::Owners => vec![
            col("Owner SID", ColumnKind::Text),
            col("Owner name", ColumnKind::Text),
            col("File count", ColumnKind::Number),
            col(size_header, ColumnKind::Bytes),
            col("Allocated size unavailable (files)", ColumnKind::Number),
            col("Stale file count", ColumnKind::Number),
            // Tracked as logical size only -- `OwnerStat` has no stale
            // allocated figure -- so this column ignores `size_mode`.
            col("Stale logical size (bytes)", ColumnKind::Bytes),
        ],
        ReportDataset::Errors => vec![
            col("Error ID", ColumnKind::Number),
            col("Node ID", ColumnKind::Number),
            col("Path", ColumnKind::Text),
            col("Phase", ColumnKind::Text),
            col("OS code", ColumnKind::Number),
            col("Message", ColumnKind::Text),
        ],
    }
}

fn object_type_label(t: ObjectType) -> &'static str {
    match t {
        ObjectType::File => "File",
        ObjectType::Directory => "Directory",
        ObjectType::ReparsePoint => "Reparse point",
        ObjectType::Other => "Other",
    }
}

fn files_row(entry: &NodeEntry, size_mode: SizeMode) -> Vec<ReportCell> {
    let size = match size_mode {
        SizeMode::Logical => Some(entry.node.logical_size),
        SizeMode::Allocated => entry.node.allocated_size,
    };
    vec![
        ReportCell::Text(entry.node.name.clone()),
        ReportCell::Text(entry.node.display_path.clone()),
        ReportCell::Text(object_type_label(entry.node.object_type).to_string()),
        ReportCell::Number(size.map(to_i64)),
        ReportCell::Text(entry.extension.clone().unwrap_or_default()),
        ReportCell::Timestamp(entry.node.modified_at),
        ReportCell::Timestamp(entry.node.created_at),
        ReportCell::Text(entry.node.owner_sid.clone().unwrap_or_default()),
        ReportCell::Number(Some(to_i64(entry.error_count))),
    ]
}

fn extension_row(stat: &ExtensionStat, size_mode: SizeMode) -> Vec<ReportCell> {
    let size = match size_mode {
        SizeMode::Logical => stat.logical_bytes,
        SizeMode::Allocated => stat.allocated_bytes_known,
    };
    vec![
        ReportCell::Text(stat.extension.clone().unwrap_or_default()),
        ReportCell::Number(Some(to_i64(stat.file_count))),
        ReportCell::Number(Some(to_i64(size))),
        ReportCell::Number(Some(to_i64(stat.allocated_unknown_count))),
    ]
}

fn age_bucket_label(min_days: u32, max_days: Option<u32>) -> String {
    match max_days {
        Some(max) => format!("{min_days}-{max} days"),
        None => format!("{min_days}+ days"),
    }
}

fn age_row(bucket: &AgeBucket, size_mode: SizeMode) -> Vec<ReportCell> {
    let size = match size_mode {
        SizeMode::Logical => bucket.logical_bytes,
        SizeMode::Allocated => bucket.allocated_bytes_known,
    };
    vec![
        ReportCell::Text(age_bucket_label(bucket.min_age_days, bucket.max_age_days)),
        ReportCell::Number(Some(to_i64(bucket.file_count))),
        ReportCell::Number(Some(to_i64(size))),
        ReportCell::Number(Some(to_i64(bucket.allocated_unknown_count))),
    ]
}

/// Files with no modification timestamp fall outside every bucket
/// (`age_breakdown` tracks them separately); represented as one extra row so
/// the export accounts for every file, not just the bucketed ones.
fn age_unknown_row(
    unknown_file_count: u64,
    unknown_logical_bytes: u64,
    size_mode: SizeMode,
) -> Vec<ReportCell> {
    // The query layer does not compute an allocated figure for this group,
    // so allocated mode leaves size and unavailable-count empty rather than
    // guessing at a number nobody has verified.
    let size = match size_mode {
        SizeMode::Logical => Some(to_i64(unknown_logical_bytes)),
        SizeMode::Allocated => None,
    };
    vec![
        ReportCell::Text("Unknown (no modified date)".to_string()),
        ReportCell::Number(Some(to_i64(unknown_file_count))),
        ReportCell::Number(size),
        ReportCell::Number(None),
    ]
}

fn owner_row(stat: &OwnerStat, size_mode: SizeMode) -> Vec<ReportCell> {
    let size = match size_mode {
        SizeMode::Logical => stat.logical_bytes,
        SizeMode::Allocated => stat.allocated_bytes_known,
    };
    vec![
        ReportCell::Text(stat.owner_sid.clone().unwrap_or_default()),
        ReportCell::Text(stat.owner_name.clone().unwrap_or_default()),
        ReportCell::Number(Some(to_i64(stat.file_count))),
        ReportCell::Number(Some(to_i64(size))),
        ReportCell::Number(Some(to_i64(stat.allocated_unknown_count))),
        ReportCell::Number(Some(to_i64(stat.stale_file_count))),
        ReportCell::Number(Some(to_i64(stat.stale_logical_bytes))),
    ]
}

fn error_row(err: &ScanErrorEntry) -> Vec<ReportCell> {
    vec![
        ReportCell::Number(Some(err.error_id)),
        ReportCell::Number(err.node_id.map(|n| n.0)),
        ReportCell::Text(err.path.clone()),
        ReportCell::Text(err.phase.clone()),
        ReportCell::Number(err.os_code.map(i64::from)),
        ReportCell::Text(err.message.clone()),
    ]
}

// ---------------------------------------------------------------------------
// Disclosure metadata (FR-1005)
// ---------------------------------------------------------------------------

fn dataset_label(dataset: ReportDataset) -> &'static str {
    match dataset {
        ReportDataset::Files => "Files",
        ReportDataset::Extensions => "Extensions",
        ReportDataset::Ages => "Ages",
        ReportDataset::Owners => "Owners",
        ReportDataset::Errors => "Errors",
    }
}

/// Disclosure block content, identical in substance between formats -- only
/// the container differs (CSV comment preamble vs. an XLSX sheet).
#[derive(Debug, Clone)]
pub struct ReportMeta {
    pub dataset: ReportDataset,
    /// From [`ReportScope::scope_label`], which the interface contract
    /// documents as existing specifically for this block. `None` renders as
    /// "Whole scan" -- the spec does not name a value for an unscoped
    /// export, so this is the export module's own choice.
    pub scope_label: String,
    pub generated_at_ms: i64,
    pub partial: bool,
    pub size_mode: SizeMode,
    pub filters: Vec<String>,
    /// `Some` once the dataset has been walked in `Allocated` size mode;
    /// `None` for `Logical` mode and for datasets with no size concept
    /// (Errors), where the count would not mean anything.
    pub allocated_unknown_count: Option<u64>,
    /// Set only by the XLSX writer, after it knows whether the sheet's row
    /// limit was actually hit. Always `None` for CSV, which has no such
    /// limit.
    pub row_limit_note: Option<String>,
}

impl ReportMeta {
    /// Ordered key/value pairs for the disclosure block.
    pub fn disclosure_lines(&self) -> Vec<(&'static str, String)> {
        let mut lines = vec![
            ("Dataset", dataset_label(self.dataset).to_string()),
            ("Scan root", self.scope_label.clone()),
            ("Report generated", utc_iso_from_ms(self.generated_at_ms)),
            (
                "Scan state",
                if self.partial {
                    "Partial (scan still running)".to_string()
                } else {
                    "Completed".to_string()
                },
            ),
            (
                "Size mode",
                match self.size_mode {
                    SizeMode::Logical => "Logical size".to_string(),
                    SizeMode::Allocated => "Allocated size on disk".to_string(),
                },
            ),
            (
                "Active filters",
                if self.filters.is_empty() {
                    "None".to_string()
                } else {
                    self.filters.join("; ")
                },
            ),
        ];
        if let Some(unknown) = self.allocated_unknown_count {
            lines.push((
                "Allocated size unavailable for",
                format!("{unknown} file(s)"),
            ));
        }
        if let Some(note) = &self.row_limit_note {
            lines.push(("Row limit", note.clone()));
        }
        lines
    }
}

fn base_meta(
    scope: &ReportScope,
    partial: bool,
    allocated_unknown_count: Option<u64>,
) -> ReportMeta {
    ReportMeta {
        dataset: scope.dataset,
        scope_label: scope
            .scope_label
            .clone()
            .unwrap_or_else(|| "Whole scan".to_string()),
        generated_at_ms: scope.now_ms,
        partial,
        size_mode: scope.size_mode,
        filters: scope.filter_labels.clone(),
        allocated_unknown_count,
        row_limit_note: None,
    }
}

/// `2026-08-16 10:30:00 UTC` from unix milliseconds. Deliberately
/// self-contained (same civil-from-days algorithm as
/// `operations::plan::utc_civil`) rather than importing that feature module,
/// so report export has no dependency on the file-operation feature area for
/// a one-line date format.
fn utc_iso_from_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let ms_of_day = ms.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let seconds = ms_of_day / 1_000;
    let (h, min, s) = (seconds / 3_600, (seconds / 60) % 60, seconds % 60);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}:{s:02} UTC")
}

// ---------------------------------------------------------------------------
// Streaming cursor
// ---------------------------------------------------------------------------

/// Cancellation surfaced as an [`AppError`], matching the
/// `ScanFailure::Cancelled` -> `SCAN_CANCELLED` convention in
/// `scan::traits`.
pub(crate) fn cancelled_error() -> AppError {
    AppError::new(
        ErrorCategory::Operation,
        "REPORT_EXPORT_CANCELLED",
        "Export cancelled",
    )
}

/// Writes to a sibling `<final>.part` and only ever renames into place;
/// dropped before [`PartFileGuard::mark_finished`] is called, it removes the
/// partial file. Mirrors `operations::archive::ArchiveBuilder`'s guard
/// (ADR-012 decision 9).
pub(crate) struct PartFileGuard {
    path: PathBuf,
    finished: bool,
}

impl PartFileGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            finished: false,
        }
    }

    pub(crate) fn mark_finished(&mut self) {
        self.finished = true;
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        if !self.finished {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// `<dest>` with a literal `.part` suffix appended to the whole file name
/// (not replacing its extension), e.g. `report.csv` -> `report.csv.part`.
pub(crate) fn part_path_for(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_owned();
    os.push(".part");
    PathBuf::from(os)
}

/// Pages one dataset from a [`QueryService`], yielding already-converted
/// [`ReportCell`] rows a page at a time. [`DatasetCursor::new`] eagerly fetches
/// the first batch -- enough to know [`ReportMeta`] in full -- before either
/// writer emits a byte.
pub struct DatasetCursor<'a> {
    query: &'a dyn QueryService,
    scope: ReportScope,
    offset: u64,
    done: bool,
    buffered: Option<Vec<Vec<ReportCell>>>,
    total_hint: Option<u64>,
}

impl<'a> DatasetCursor<'a> {
    pub fn new(query: &'a dyn QueryService, scope: &ReportScope) -> AppResult<(Self, ReportMeta)> {
        match scope.dataset {
            ReportDataset::Files => Self::new_files(query, scope),
            ReportDataset::Extensions => Self::new_extensions(query, scope),
            ReportDataset::Ages => Self::new_ages(query, scope),
            ReportDataset::Owners => Self::new_owners(query, scope),
            ReportDataset::Errors => Self::new_errors(query, scope),
        }
    }

    fn new_files(
        query: &'a dyn QueryService,
        scope: &ReportScope,
    ) -> AppResult<(Self, ReportMeta)> {
        let page_req = PageRequest {
            offset: 0,
            limit: MAX_PAGE_SIZE,
        }
        .clamped();
        let result = query.search_nodes(
            &scope.scan_id,
            &SearchRequest {
                filter: scope.filter.clone(),
                sort: scope.sort,
                page: page_req,
                include_totals: true,
            },
        )?;
        let n = result.page.items.len() as u64;
        let rows: Vec<Vec<ReportCell>> = result
            .page
            .items
            .iter()
            .map(|e| files_row(e, scope.size_mode))
            .collect();
        let done = n < u64::from(page_req.limit);
        let allocated_unknown = match scope.size_mode {
            SizeMode::Allocated => Some(
                result
                    .totals
                    .map(|t| t.allocated_unknown_count)
                    .unwrap_or(0),
            ),
            SizeMode::Logical => None,
        };
        let total_hint = result.page.total;
        let cursor = Self {
            query,
            scope: scope.clone(),
            offset: n,
            done,
            buffered: Some(rows),
            total_hint,
        };
        let meta = base_meta(scope, result.page.partial, allocated_unknown);
        Ok((cursor, meta))
    }

    fn new_errors(
        query: &'a dyn QueryService,
        scope: &ReportScope,
    ) -> AppResult<(Self, ReportMeta)> {
        let page_req = PageRequest {
            offset: 0,
            limit: MAX_PAGE_SIZE,
        }
        .clamped();
        let page = query.scan_errors(&scope.scan_id, page_req)?;
        let n = page.items.len() as u64;
        let rows: Vec<Vec<ReportCell>> = page.items.iter().map(error_row).collect();
        let done = n < u64::from(page_req.limit);
        let total_hint = page.total;
        let cursor = Self {
            query,
            scope: scope.clone(),
            offset: n,
            done,
            buffered: Some(rows),
            total_hint,
        };
        let meta = base_meta(scope, page.partial, None);
        Ok((cursor, meta))
    }

    fn new_extensions(
        query: &'a dyn QueryService,
        scope: &ReportScope,
    ) -> AppResult<(Self, ReportMeta)> {
        let breakdown =
            query.extension_breakdown(&scope.scan_id, scope.filter.scope, MAX_BREAKDOWN_LIMIT)?;
        let allocated_unknown = matches!(scope.size_mode, SizeMode::Allocated).then(|| {
            breakdown
                .items
                .iter()
                .map(|s| s.allocated_unknown_count)
                .sum()
        });
        let total_hint = Some(breakdown.items.len() as u64);
        let rows = breakdown
            .items
            .iter()
            .map(|s| extension_row(s, scope.size_mode))
            .collect();
        let cursor = Self {
            query,
            scope: scope.clone(),
            offset: 0,
            done: true,
            buffered: Some(rows),
            total_hint,
        };
        let meta = base_meta(scope, breakdown.partial, allocated_unknown);
        Ok((cursor, meta))
    }

    fn new_ages(query: &'a dyn QueryService, scope: &ReportScope) -> AppResult<(Self, ReportMeta)> {
        let breakdown = query.age_breakdown(
            &scope.scan_id,
            &AgeBreakdownRequest {
                scope: scope.filter.scope,
                thresholds_days: Vec::new(),
                now: scope.now_ms,
            },
        )?;
        let allocated_unknown = matches!(scope.size_mode, SizeMode::Allocated).then(|| {
            breakdown
                .buckets
                .iter()
                .map(|b| b.allocated_unknown_count)
                .sum()
        });
        let mut rows: Vec<Vec<ReportCell>> = breakdown
            .buckets
            .iter()
            .map(|b| age_row(b, scope.size_mode))
            .collect();
        rows.push(age_unknown_row(
            breakdown.unknown_file_count,
            breakdown.unknown_logical_bytes,
            scope.size_mode,
        ));
        let total_hint = Some(rows.len() as u64);
        let cursor = Self {
            query,
            scope: scope.clone(),
            offset: 0,
            done: true,
            buffered: Some(rows),
            total_hint,
        };
        let meta = base_meta(scope, breakdown.partial, allocated_unknown);
        Ok((cursor, meta))
    }

    fn new_owners(
        query: &'a dyn QueryService,
        scope: &ReportScope,
    ) -> AppResult<(Self, ReportMeta)> {
        let breakdown = query.owner_breakdown(
            &scope.scan_id,
            &OwnerBreakdownRequest {
                scope: scope.filter.scope,
                stale_after_days: scope.stale_after_days,
                now: scope.now_ms,
                limit: MAX_BREAKDOWN_LIMIT,
            },
        )?;
        let allocated_unknown = matches!(scope.size_mode, SizeMode::Allocated).then(|| {
            breakdown
                .items
                .iter()
                .map(|s| s.allocated_unknown_count)
                .sum()
        });
        let total_hint = Some(breakdown.items.len() as u64);
        let rows = breakdown
            .items
            .iter()
            .map(|s| owner_row(s, scope.size_mode))
            .collect();
        let cursor = Self {
            query,
            scope: scope.clone(),
            offset: 0,
            done: true,
            buffered: Some(rows),
            total_hint,
        };
        let meta = base_meta(scope, breakdown.partial, allocated_unknown);
        Ok((cursor, meta))
    }

    /// Best-effort total row count for progress reporting; `None` when it
    /// was not cheap to know (never required by the progress callback's
    /// contract).
    pub fn total_hint(&self) -> Option<u64> {
        self.total_hint
    }

    /// Next batch of rows (never larger than `MAX_PAGE_SIZE`), or `None`
    /// once the dataset is exhausted. The first call always returns the
    /// batch fetched by `new`.
    pub fn next_page(&mut self) -> AppResult<Option<Vec<Vec<ReportCell>>>> {
        if let Some(p) = self.buffered.take() {
            return Ok(Some(p));
        }
        if self.done {
            return Ok(None);
        }
        match self.scope.dataset {
            ReportDataset::Files => {
                let page_req = PageRequest {
                    offset: self.offset,
                    limit: MAX_PAGE_SIZE,
                }
                .clamped();
                let result = self.query.search_nodes(
                    &self.scope.scan_id,
                    &SearchRequest {
                        filter: self.scope.filter.clone(),
                        sort: self.scope.sort,
                        page: page_req,
                        include_totals: false,
                    },
                )?;
                let n = result.page.items.len() as u64;
                self.offset += n;
                if n < u64::from(page_req.limit) {
                    self.done = true;
                }
                if result.page.items.is_empty() {
                    return Ok(None);
                }
                Ok(Some(
                    result
                        .page
                        .items
                        .iter()
                        .map(|e| files_row(e, self.scope.size_mode))
                        .collect(),
                ))
            }
            ReportDataset::Errors => {
                let page_req = PageRequest {
                    offset: self.offset,
                    limit: MAX_PAGE_SIZE,
                }
                .clamped();
                let page = self.query.scan_errors(&self.scope.scan_id, page_req)?;
                let n = page.items.len() as u64;
                self.offset += n;
                if n < u64::from(page_req.limit) {
                    self.done = true;
                }
                if page.items.is_empty() {
                    return Ok(None);
                }
                Ok(Some(page.items.iter().map(error_row).collect()))
            }
            // Extensions/Ages/Owners are bounded to MAX_BREAKDOWN_LIMIT and
            // were fetched whole by `new`; there is never a second page.
            ReportDataset::Extensions | ReportDataset::Ages | ReportDataset::Owners => Ok(None),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::domain::{FileRecord, NodeId};

    fn sample_node() -> NodeEntry {
        NodeEntry {
            node: FileRecord {
                node_id: NodeId(1),
                parent_id: None,
                depth: 0,
                name: "readme.txt".to_string(),
                display_path: "C:\\Data\\readme.txt".to_string(),
                object_type: ObjectType::File,
                logical_size: 4_096,
                allocated_size: Some(4_096),
                created_at: Some(1_700_000_000_000),
                modified_at: Some(1_700_000_500_000),
                attributes: None,
                reparse_tag: None,
                owner_sid: Some("S-1-5-21-1-1-1-1001".to_string()),
                file_identity: None,
                hard_link_count: None,
            },
            extension: Some("txt".to_string()),
            stats: None,
            error_count: 0,
        }
    }

    #[test]
    fn columns_for_every_dataset_matches_its_row_shape() {
        for dataset in [
            ReportDataset::Files,
            ReportDataset::Extensions,
            ReportDataset::Ages,
            ReportDataset::Owners,
            ReportDataset::Errors,
        ] {
            let columns = columns_for(dataset, SizeMode::Logical);
            let row_len = match dataset {
                ReportDataset::Files => files_row(&sample_node(), SizeMode::Logical).len(),
                ReportDataset::Extensions => extension_row(
                    &ExtensionStat {
                        extension: Some("txt".into()),
                        file_count: 1,
                        logical_bytes: 1,
                        allocated_bytes_known: 1,
                        allocated_unknown_count: 0,
                    },
                    SizeMode::Logical,
                )
                .len(),
                ReportDataset::Ages => age_row(
                    &AgeBucket {
                        min_age_days: 0,
                        max_age_days: Some(30),
                        file_count: 1,
                        logical_bytes: 1,
                        allocated_bytes_known: 1,
                        allocated_unknown_count: 0,
                    },
                    SizeMode::Logical,
                )
                .len(),
                ReportDataset::Owners => owner_row(
                    &OwnerStat {
                        owner_sid: Some("S-1".into()),
                        owner_name: None,
                        file_count: 1,
                        logical_bytes: 1,
                        allocated_bytes_known: 1,
                        allocated_unknown_count: 0,
                        stale_logical_bytes: 0,
                        stale_file_count: 0,
                    },
                    SizeMode::Logical,
                )
                .len(),
                ReportDataset::Errors => error_row(&ScanErrorEntry {
                    error_id: 1,
                    node_id: None,
                    path: "C:\\x".into(),
                    phase: "enumerate".into(),
                    os_code: None,
                    message: "oops".into(),
                })
                .len(),
            };
            assert_eq!(
                columns.len(),
                row_len,
                "{dataset:?} header/row length mismatch"
            );
        }
    }

    #[test]
    fn allocated_size_mode_switches_the_size_column_header() {
        let logical = columns_for(ReportDataset::Files, SizeMode::Logical);
        let allocated = columns_for(ReportDataset::Files, SizeMode::Allocated);
        assert!(logical[3].header.contains("Logical"));
        assert!(allocated[3].header.contains("Allocated"));
    }

    #[test]
    fn files_row_never_substitutes_logical_size_for_missing_allocated_size() {
        let mut node = sample_node();
        node.node.allocated_size = None;
        let row = files_row(&node, SizeMode::Allocated);
        assert_eq!(row[3], ReportCell::Number(None));
        let row = files_row(&node, SizeMode::Logical);
        assert_eq!(row[3], ReportCell::Number(Some(4_096)));
    }

    #[test]
    fn utc_iso_from_ms_matches_known_instants() {
        assert_eq!(utc_iso_from_ms(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(
            utc_iso_from_ms(1_700_000_000_000),
            "2023-11-14 22:13:20 UTC"
        );
    }

    #[test]
    fn disclosure_lines_carry_every_fr1005_field_and_default_scope_label() {
        let meta = ReportMeta {
            dataset: ReportDataset::Files,
            scope_label: "Whole scan".to_string(),
            generated_at_ms: 0,
            partial: true,
            size_mode: SizeMode::Allocated,
            filters: vec!["extension: jpg, mp4".to_string()],
            allocated_unknown_count: Some(3),
            row_limit_note: Some("truncated".to_string()),
        };
        let lines = meta.disclosure_lines();
        let get = |key: &str| {
            lines
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
        };
        assert_eq!(get("Scan root"), Some("Whole scan".to_string()));
        assert_eq!(
            get("Report generated"),
            Some("1970-01-01 00:00:00 UTC".to_string())
        );
        assert_eq!(
            get("Scan state"),
            Some("Partial (scan still running)".to_string())
        );
        assert_eq!(get("Size mode"), Some("Allocated size on disk".to_string()));
        assert_eq!(
            get("Active filters"),
            Some("extension: jpg, mp4".to_string())
        );
        assert_eq!(
            get("Allocated size unavailable for"),
            Some("3 file(s)".to_string())
        );
        assert_eq!(get("Row limit"), Some("truncated".to_string()));
    }

    #[test]
    fn part_path_appends_rather_than_replaces_the_extension() {
        // Built with `join` rather than a literal `C:\out\report.csv`: a
        // backslash is not a separator on unix, so a hard-coded Windows path
        // makes `file_name()` return the whole string and the assertion
        // passes or fails for reasons that have nothing to do with `.part`.
        let p = part_path_for(&Path::new("out").join("report.csv"));
        assert_eq!(p.file_name().unwrap().to_str().unwrap(), "report.csv.part");
        assert_eq!(p.parent(), Some(Path::new("out")));
    }

    #[test]
    fn part_file_guard_removes_the_file_unless_marked_finished() {
        let dir =
            std::env::temp_dir().join(format!("omnispace-report-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("orphan.part");
        std::fs::write(&path, b"partial").unwrap();
        {
            let _guard = PartFileGuard::new(path.clone());
        }
        assert!(!path.exists());

        std::fs::write(&path, b"partial").unwrap();
        {
            let mut guard = PartFileGuard::new(path.clone());
            guard.mark_finished();
        }
        assert!(path.exists());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }
}
