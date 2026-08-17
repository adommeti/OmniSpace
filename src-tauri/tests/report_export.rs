//! Report export integration tests (ADR-012 decisions 6, 8, 9; PRD
//! FR-1004/FR-1005; TEST_STRATEGY.md §7).
//!
//! Exercises `import_export::report` against real per-scan SQLite databases
//! (built directly through `ScanWriter`, the same writer the scanner uses),
//! so the formula-injection, RFC 4180, typed-cell and streaming behaviour is
//! verified against the actual query layer, not a hand-rolled double.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use omnispace_lib::db::{NewScan, ScanDb, ScanWriter};
use omnispace_lib::domain::{
    CancellationToken, FileRecord, NodeId, ObjectType, ScanErrorRecord, ScanId, ScanProfile,
    ScanState, TargetKind,
};
use omnispace_lib::import_export::api::{ReportDataset, ReportScope, SizeMode};
use omnispace_lib::import_export::report::{export_csv, export_xlsx, DatasetCursor};
use omnispace_lib::query::{
    NodeFilter, ScanDbLocator, SortSpec, SqliteQueryService, MAX_PAGE_SIZE,
};
use omnispace_lib::AppResult;

struct DirLocator(PathBuf);

impl ScanDbLocator for DirLocator {
    fn locate(&self, scan_id: &ScanId) -> AppResult<PathBuf> {
        Ok(self.0.join(format!("{}.db", scan_id.as_str())))
    }
}

fn new_scan(id: &str, root: &str) -> NewScan {
    NewScan {
        scan_id: ScanId::new(id),
        root_display_path: root.into(),
        root_internal_path: format!("\\\\?\\{root}"),
        target_kind: TargetKind::LocalFolder,
        profile: ScanProfile::Admin,
        started_at: 1_000,
        filesystem_type: Some("NTFS".into()),
        volume_identity: None,
    }
}

fn root_dir() -> FileRecord {
    FileRecord {
        node_id: NodeId(1),
        parent_id: None,
        depth: 0,
        name: "Data".into(),
        display_path: "D:\\Data".into(),
        object_type: ObjectType::Directory,
        logical_size: 0,
        allocated_size: None,
        created_at: Some(1_000),
        modified_at: Some(1_000),
        attributes: None,
        reparse_tag: None,
        owner_sid: None,
        file_identity: None,
        hard_link_count: None,
    }
}

fn plain_file(id: i64, name: &str) -> FileRecord {
    FileRecord {
        node_id: NodeId(id),
        parent_id: Some(NodeId(1)),
        depth: 1,
        name: name.into(),
        display_path: format!("D:\\Data\\{name}"),
        object_type: ObjectType::File,
        logical_size: 1_234,
        allocated_size: Some(4_096),
        created_at: Some(1_700_000_000_000),
        modified_at: Some(1_700_000_100_000),
        attributes: None,
        reparse_tag: None,
        owner_sid: Some("S-1-5-21-1-1-1-1001".into()),
        file_identity: None,
        hard_link_count: None,
    }
}

/// Writes `files` (a root directory is added automatically) into a fresh
/// scan database at `dir/<id>.db` and finalizes it as `Completed`.
fn write_scan(dir: &Path, id: &str, files: Vec<FileRecord>) -> ScanId {
    write_scan_with_state(dir, id, files, Vec::new(), Some(ScanState::Completed))
}

fn write_scan_with_state(
    dir: &Path,
    id: &str,
    files: Vec<FileRecord>,
    errors: Vec<ScanErrorRecord>,
    finalize_as: Option<ScanState>,
) -> ScanId {
    let db = ScanDb::create(dir.join(format!("{id}.db")), &new_scan(id, "D:\\Data")).unwrap();
    let mut writer = ScanWriter::new(db).unwrap();
    let mut records = vec![root_dir()];
    records.extend(files);
    writer.write_records(&records).unwrap();
    if !errors.is_empty() {
        writer.write_errors(&errors).unwrap();
    }
    if let Some(state) = finalize_as {
        writer.finalize(state, 2_000).unwrap();
    }
    ScanId::new(id)
}

/// A flat scan of `count` files under one directory -- enough to force
/// multi-page streaming when `count > MAX_PAGE_SIZE`.
fn write_flat_scan(dir: &Path, id: &str, count: i64) -> ScanId {
    let files = (0..count)
        .map(|i| {
            let mut f = plain_file(2 + i, &format!("file{i:05}.txt"));
            f.modified_at = Some(1_700_000_000_000 + i);
            f
        })
        .collect();
    write_scan(dir, id, files)
}

fn make_scope(scan_id: &ScanId, dataset: ReportDataset, size_mode: SizeMode) -> ReportScope {
    ReportScope {
        scan_id: scan_id.clone(),
        dataset,
        // Files only, which is what `toNodeFilter` in the explorer sends by
        // default. An empty `object_types` means "files, directories and
        // reparse points alike", so leaving it default puts the scan root
        // directory in front of every file row and shifts each cell
        // assertion below onto the root instead of the file it names.
        filter: NodeFilter {
            object_types: vec![ObjectType::File],
            ..NodeFilter::default()
        },
        sort: SortSpec::default(),
        size_mode,
        scope_label: Some("D:\\Data".to_string()),
        filter_labels: vec!["extension: txt".to_string()],
        now_ms: 1_760_000_000_000,
        stale_after_days: 90,
    }
}

fn service_for(dir: &Path) -> SqliteQueryService {
    SqliteQueryService::new(DirLocator(dir.to_path_buf()))
}

// ---------------------------------------------------------------------------
// CSV formula injection (ADR-012 decision 6)
// ---------------------------------------------------------------------------

#[test]
fn csv_neutralises_every_owasp_formula_opener_and_round_trips_the_original_name() {
    let tmp = tempfile::tempdir().unwrap();
    let dangerous = [
        "=cmd|' /C calc'!A0",
        "+1+1",
        "-1+1",
        "@SUM(A1:A9)",
        "\ttabbed.txt",
    ];
    let files = dangerous
        .iter()
        .enumerate()
        .map(|(i, name)| plain_file(2 + i as i64, name))
        .collect();
    let scan_id = write_scan(tmp.path(), "inject", files);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    export_csv(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let content = fs::read_to_string(&dest).unwrap();
    for name in dangerous {
        let neutralised = format!("'{name}");
        assert!(
            content.contains(&neutralised),
            "expected {neutralised:?} in CSV, got:\n{content}"
        );
        // Stripping the leading marker apostrophe recovers the exact
        // original filename -- the round trip preserves intent.
        assert!(content.contains(name), "original {name:?} not recoverable");
    }
}

#[test]
fn the_calc_payload_survives_the_csv_round_trip_neutralised_on_exact_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let payload = "=cmd|' /C calc'!A0";
    let scan_id = write_scan(tmp.path(), "calc", vec![plain_file(2, payload)]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    export_csv(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let content = fs::read_to_string(&dest).unwrap();
    let data_line = content
        .lines()
        .find(|l| l.contains("cmd"))
        .expect("data row for the payload file");
    // No RFC 4180 quoting is needed (no comma/quote/CRLF in the payload), so
    // the Name field is exactly the neutralised string, comma-terminated.
    assert!(
        data_line.starts_with(&format!("'{payload},")),
        "unexpected exact bytes: {data_line:?}"
    );
}

#[test]
fn xlsx_never_emits_a_formula_and_stores_the_payload_as_a_plain_string() {
    let tmp = tempfile::tempdir().unwrap();
    let payload = "=cmd|' /C calc'!A0";
    let scan_id = write_scan(tmp.path(), "calc_xlsx", vec![plain_file(2, payload)]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.xlsx");
    let cancel = CancellationToken::new();
    export_xlsx(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let worksheets_xml = zip_worksheets_xml(&dest);
    assert!(
        !worksheets_xml.contains("<f>"),
        "a report export must never emit a formula cell"
    );
    // Wherever the writer chose to store the string (shared strings table or
    // an inline string cell), it must appear as literal text somewhere in
    // the package -- proving it was written as data, not interpreted.
    let all_xml = zip_all_xml_text(&dest);
    assert!(
        all_xml.contains(payload),
        "payload must be stored as a literal string cell"
    );
}

// ---------------------------------------------------------------------------
// RFC 4180 quoting
// ---------------------------------------------------------------------------

#[test]
fn csv_quotes_fields_containing_comma_quote_or_newline() {
    let tmp = tempfile::tempdir().unwrap();
    let files = vec![
        plain_file(2, "a,b.txt"),
        plain_file(3, "a\"b.txt"),
        plain_file(4, "a\nb.txt"),
    ];
    let scan_id = write_scan(tmp.path(), "quoting", files);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    export_csv(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let content = fs::read_to_string(&dest).unwrap();
    assert!(content.contains("\"a,b.txt\""));
    assert!(content.contains("\"a\"\"b.txt\""));
    assert!(content.contains("\"a\nb.txt\""));
}

// ---------------------------------------------------------------------------
// Typed XLSX cells (PRD FR-1004)
// ---------------------------------------------------------------------------

#[test]
fn xlsx_writes_size_and_dates_as_typed_cells_not_inline_strings() {
    let tmp = tempfile::tempdir().unwrap();
    let scan_id = write_scan(tmp.path(), "typed", vec![plain_file(2, "typed.txt")]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.xlsx");
    let cancel = CancellationToken::new();
    export_xlsx(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    // Cell references restart at A1 on every sheet, so this must be scoped
    // to the "Files" sheet's own XML part -- searching the workbook's
    // worksheet XML concatenated together would risk matching the "Export
    // info" sheet's own D2/F2 cells instead (caught by a standalone
    // reproduction against the real crate before this test was written).
    let xml = sheet_xml_by_name(&dest, "Files");
    // Column D = "Logical size (bytes)", column F = "Modified", row 2 = the
    // single file row (row 1 is the header).
    let size_cell = find_cell(&xml, "D2").expect("size cell present");
    assert!(!is_string_typed(size_cell), "size cell: {size_cell}");
    assert!(size_cell.contains("1234"), "size cell: {size_cell}");

    let modified_cell = find_cell(&xml, "F2").expect("modified cell present");
    assert!(
        !is_string_typed(modified_cell),
        "modified cell: {modified_cell}"
    );
    assert!(
        modified_cell.contains("<v>"),
        "modified cell: {modified_cell}"
    );
}

#[test]
fn a_null_modified_timestamp_produces_an_empty_xlsx_cell_not_zero_or_epoch() {
    let tmp = tempfile::tempdir().unwrap();
    let mut file = plain_file(2, "no_date.txt");
    file.modified_at = None;
    let scan_id = write_scan(tmp.path(), "nulldate", vec![file]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.xlsx");
    let cancel = CancellationToken::new();
    export_xlsx(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let xml = sheet_xml_by_name(&dest, "Files");
    assert!(
        find_cell(&xml, "F2").is_none(),
        "unwritten cell must not appear at all, got: {xml}"
    );
}

#[test]
fn a_null_modified_timestamp_produces_an_empty_csv_field_not_zero() {
    let tmp = tempfile::tempdir().unwrap();
    let mut file = plain_file(2, "no_date.csv.txt");
    file.modified_at = None;
    let scan_id = write_scan(tmp.path(), "nulldate_csv", vec![file]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    export_csv(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let content = fs::read_to_string(&dest).unwrap();
    let data_line = content
        .lines()
        .find(|l| l.contains("no_date.csv.txt"))
        .unwrap();
    let fields: Vec<&str> = data_line.split(',').collect();
    // Name,Path,Type,Size,Extension,Modified,Created,Owner,Errors
    assert_eq!(fields[5], "", "Modified field must be empty, not 0");
}

// ---------------------------------------------------------------------------
// Disclosure block (FR-1005)
// ---------------------------------------------------------------------------

#[test]
fn csv_preamble_discloses_scan_root_time_state_size_mode_and_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let scan_id = write_scan(tmp.path(), "disclose_csv", vec![plain_file(2, "a.txt")]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Allocated);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    export_csv(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let content = fs::read_to_string(&dest).unwrap();
    let preamble: Vec<&str> = content.lines().take_while(|l| l.starts_with('#')).collect();
    let preamble_text = preamble.join("\n");
    assert!(preamble_text.contains("D:\\Data"));
    assert!(preamble_text.contains("Completed"));
    assert!(preamble_text.contains("Allocated size on disk"));
    assert!(preamble_text.contains("extension: txt"));
    assert!(preamble_text.contains("Report generated"));
}

#[test]
fn xlsx_export_info_sheet_discloses_scan_root_time_state_size_mode_and_filters() {
    let tmp = tempfile::tempdir().unwrap();
    let scan_id = write_scan(tmp.path(), "disclose_xlsx", vec![plain_file(2, "a.txt")]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Allocated);
    let dest = tmp.path().join("report.xlsx");
    let cancel = CancellationToken::new();
    export_xlsx(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let all_xml = zip_all_xml_text(&dest);
    assert!(all_xml.contains("D:\\Data"));
    assert!(all_xml.contains("Completed"));
    assert!(all_xml.contains("Allocated size on disk"));
    assert!(all_xml.contains("extension: txt"));
    assert!(all_xml.contains("Export info"));
}

#[test]
fn a_scan_still_running_is_disclosed_as_partial() {
    let tmp = tempfile::tempdir().unwrap();
    // No `finalize` call: `scan_metadata.state` stays `Queued`, which is not
    // a terminal state, so the scan reads as partial.
    let scan_id = write_scan_with_state(
        tmp.path(),
        "partial",
        vec![plain_file(2, "a.txt")],
        Vec::new(),
        None,
    );
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    export_csv(&service, &scope, &dest, &cancel, &mut |_, _| {}).unwrap();

    let content = fs::read_to_string(&dest).unwrap();
    assert!(content.contains("Partial (scan still running)"));
}

// ---------------------------------------------------------------------------
// Cancellation and atomic writes (ADR-012 decision 9)
// ---------------------------------------------------------------------------

#[test]
fn a_pre_cancelled_csv_export_leaves_no_file_and_no_part_file() {
    let tmp = tempfile::tempdir().unwrap();
    let scan_id = write_scan(tmp.path(), "cancel_csv", vec![plain_file(2, "a.txt")]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    cancel.cancel();

    let result = export_csv(&service, &scope, &dest, &cancel, &mut |_, _| {});
    assert!(result.is_err());
    assert!(!dest.exists());
    assert!(!part_path(&dest).exists());
}

#[test]
fn a_pre_cancelled_xlsx_export_leaves_no_file_and_no_part_file() {
    let tmp = tempfile::tempdir().unwrap();
    let scan_id = write_scan(tmp.path(), "cancel_xlsx", vec![plain_file(2, "a.txt")]);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.xlsx");
    let cancel = CancellationToken::new();
    cancel.cancel();

    let result = export_xlsx(&service, &scope, &dest, &cancel, &mut |_, _| {});
    assert!(result.is_err());
    assert!(!dest.exists());
    assert!(!part_path(&dest).exists());
}

#[test]
fn cancelling_mid_stream_leaves_no_partial_csv_file_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let scan_id = write_flat_scan(tmp.path(), "cancel_mid", 1_500);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let mut first_page_seen = false;

    // Cancel from inside the progress callback, which only fires after a
    // page has actually been written to the `.part` file -- proving the
    // guard cleans up a *genuinely* partial file, not just a pre-flight
    // check.
    let result = export_csv(&service, &scope, &dest, &cancel, &mut |_rows, _total| {
        if !first_page_seen {
            first_page_seen = true;
            cancel_trigger.cancel();
        }
    });

    assert!(
        first_page_seen,
        "expected at least one page to be written first"
    );
    assert!(result.is_err());
    assert!(!dest.exists());
    assert!(!part_path(&dest).exists());
}

// ---------------------------------------------------------------------------
// Streaming (CLAUDE.md invariant 4, ADR-012 decision 8)
// ---------------------------------------------------------------------------

#[test]
fn files_dataset_never_requests_more_than_max_page_size_and_needs_multiple_pages() {
    let tmp = tempfile::tempdir().unwrap();
    let scan_id = write_flat_scan(tmp.path(), "paging", 1_500);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);

    let (mut cursor, _meta) = DatasetCursor::new(&service, &scope).unwrap();
    let mut pages = 0usize;
    let mut total = 0usize;
    while let Some(page) = cursor.next_page().unwrap() {
        assert!(
            page.len() <= MAX_PAGE_SIZE as usize,
            "page of {} rows exceeds MAX_PAGE_SIZE",
            page.len()
        );
        total += page.len();
        pages += 1;
    }
    assert_eq!(total, 1_500);
    assert!(
        pages > 1,
        "1500 rows must need more than one MAX_PAGE_SIZE page"
    );
}

#[test]
fn a_full_csv_export_streams_every_row_of_a_multi_page_dataset() {
    let tmp = tempfile::tempdir().unwrap();
    let scan_id = write_flat_scan(tmp.path(), "stream_csv", 1_500);
    let service = service_for(tmp.path());
    let scope = make_scope(&scan_id, ReportDataset::Files, SizeMode::Logical);
    let dest = tmp.path().join("report.csv");
    let cancel = CancellationToken::new();
    let mut progress_calls = 0u32;
    export_csv(&service, &scope, &dest, &cancel, &mut |_rows, _total| {
        progress_calls += 1;
    })
    .unwrap();

    let content = fs::read_to_string(&dest).unwrap();
    let data_lines = content
        .lines()
        .skip_while(|l| l.starts_with('#') || l.is_empty())
        .skip(1) // header
        .count();
    assert_eq!(data_lines, 1_500);
    assert!(progress_calls > 1, "expected more than one progress tick");
}

// ---------------------------------------------------------------------------
// XML/zip helpers
// ---------------------------------------------------------------------------

fn part_path(dest: &Path) -> PathBuf {
    PathBuf::from(format!("{}.part", dest.to_string_lossy()))
}

/// Every XML/rels part in the package concatenated. Deliberately agnostic to
/// *which* part (shared strings table vs. an inline string cell) a value
/// ends up in -- both formats are valid ways for `rust_xlsxwriter` to store
/// a string, and this crate does not depend on which one it picks.
fn zip_all_xml_text(path: &Path) -> String {
    let file = fs::File::open(path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let mut combined = String::new();
    for i in 0..archive.len() {
        let name = archive.by_index(i).unwrap().name().to_string();
        if name.ends_with(".xml") || name.ends_with(".rels") {
            let mut zf = archive.by_index(i).unwrap();
            let mut buf = String::new();
            if zf.read_to_string(&mut buf).is_ok() {
                combined.push_str(&buf);
            }
        }
    }
    combined
}

/// Every `xl/worksheets/*.xml` part concatenated, for checks that don't need
/// to distinguish which sheet a cell lives on.
fn zip_worksheets_xml(path: &Path) -> String {
    let file = fs::File::open(path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let mut combined = String::new();
    for i in 0..archive.len() {
        let name = archive.by_index(i).unwrap().name().to_string();
        if name.starts_with("xl/worksheets/") {
            let mut zf = archive.by_index(i).unwrap();
            let mut buf = String::new();
            zf.read_to_string(&mut buf).unwrap();
            combined.push_str(&buf);
        }
    }
    combined
}

fn zip_text(path: &Path, entry: &str) -> String {
    let file = fs::File::open(path).unwrap();
    let mut archive = zip::ZipArchive::new(file).unwrap();
    let mut zf = archive.by_name(entry).unwrap();
    let mut buf = String::new();
    zf.read_to_string(&mut buf).unwrap();
    buf
}

/// Resolves `sheet_name` to its worksheet XML content by walking
/// `xl/workbook.xml` (name -> `r:id`) then `xl/_rels/workbook.xml.rels`
/// (`r:id` -> part path). Required for any cell-reference-specific
/// assertion: cell references (`A1`, `B2`, ...) restart at every sheet, so
/// searching the worksheet XML parts concatenated together risks matching a
/// *different* sheet's cell at the same reference -- in this workbook, the
/// "Export info" sheet's own `A2`/`B2`/`D2`/`F2` cells. This exact
/// collision was reproduced against the real `rust_xlsxwriter` crate before
/// this helper was added.
fn sheet_xml_by_name(path: &Path, sheet_name: &str) -> String {
    let workbook_xml = zip_text(path, "xl/workbook.xml");
    let needle = format!("name=\"{sheet_name}\"");
    let idx = workbook_xml
        .find(&needle)
        .unwrap_or_else(|| panic!("sheet {sheet_name:?} not found in workbook.xml"));
    let tag_end = workbook_xml[idx..].find('/').unwrap() + idx;
    let tag = &workbook_xml[idx..tag_end];
    let rid_marker = "r:id=\"";
    let rid_start = tag.find(rid_marker).unwrap() + rid_marker.len();
    let rid_end = tag[rid_start..].find('"').unwrap() + rid_start;
    let rid = &tag[rid_start..rid_end];

    let rels_xml = zip_text(path, "xl/_rels/workbook.xml.rels");
    let rel_needle = format!("Id=\"{rid}\"");
    let rel_idx = rels_xml.find(&rel_needle).unwrap();
    let target_marker = "Target=\"";
    let target_start =
        rels_xml[rel_idx..].find(target_marker).unwrap() + rel_idx + target_marker.len();
    let target_end = rels_xml[target_start..].find('"').unwrap() + target_start;
    let target = &rels_xml[target_start..target_end];

    zip_text(path, &format!("xl/{target}"))
}

/// Extracts the `<c r="...">...</c>` (or self-closing) element for cell
/// reference `r` from `xml`.
fn find_cell<'a>(xml: &'a str, r: &str) -> Option<&'a str> {
    let needle = format!("<c r=\"{r}\"");
    let start = xml.find(&needle)?;
    let rest = &xml[start..];
    let tag_end = rest.find('>')?;
    if rest.as_bytes()[tag_end - 1] == b'/' {
        Some(&rest[..=tag_end])
    } else {
        let close = rest.find("</c>")?;
        Some(&rest[..close + 4])
    }
}

fn is_string_typed(cell_xml: &str) -> bool {
    cell_xml.contains("t=\"s\"")
        || cell_xml.contains("t=\"str\"")
        || cell_xml.contains("t=\"inlineStr\"")
}
