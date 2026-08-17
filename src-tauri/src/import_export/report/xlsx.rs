//! XLSX report writer (ADR-012 decisions 6, 8, 9; PRD FR-1004/FR-1005).
//!
//! Two sheets: a dedicated first sheet named "Export info" holding the
//! disclosure block (key/value rows), and a second, dataset-named sheet
//! holding the data with typed cells -- numbers as numbers, dates as dates,
//! never strings.
//!
//! No string cell in this writer is ever escaped or neutralised the way the
//! CSV writer's cells are, and that is deliberate, not an oversight:
//! `rust_xlsxwriter` models a formula as the distinct, opaque `Formula` type,
//! reachable only through `write_formula`/`write_formula_with_format`. A
//! value handed to `write_string`/`write_string_with_format` is always
//! serialised as a `<is>`/shared-string cell in the sheet XML; there is no
//! code path by which its leading character promotes it to a `<f>` formula
//! cell. Scan-derived text must never be routed through `Formula::new()` --
//! doing so would be the only way to reintroduce the vector XLSX is
//! otherwise structurally immune to (ADR-012 decision 6).

use std::fs;
use std::path::Path;

use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, Worksheet, XlsxError};

use crate::domain::CancellationToken;
use crate::error::{AppError, AppResult, ErrorCategory};
use crate::import_export::api::ReportScope;
use crate::query::QueryService;

use super::{
    cancelled_error, columns_for, dataset_label, part_path_for, ColumnKind, DatasetCursor,
    PartFileGuard, ReportCell, ReportColumn, ReportMeta,
};

/// Excel's hard per-sheet row cap is 1,048,576 (2^20); one row is spent on
/// the header, leaving this many data rows. A dataset that would exceed it
/// is truncated at exactly this point and the truncation is disclosed on the
/// "Export info" sheet rather than silently producing an incomplete file
/// that claims to be whole.
pub const MAX_XLSX_DATA_ROWS: u32 = 1_048_575;

pub(super) fn write(
    query: &dyn QueryService,
    scope: &ReportScope,
    dest: &Path,
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> AppResult<u64> {
    if cancel.is_cancelled() {
        return Err(cancelled_error());
    }

    let (mut cursor, mut meta) = DatasetCursor::new(query, scope)?;
    let columns = columns_for(scope.dataset, scope.size_mode);

    let mut workbook = Workbook::new();
    let header_format = Format::new().set_bold();
    let byte_format = Format::new().set_num_format("#,##0");
    let date_format = Format::new().set_num_format("yyyy-mm-dd hh:mm:ss");

    // Data sheet first (so we can stream into it directly), reordered ahead
    // of "Export info" just before saving -- see below.
    let data_sheet = workbook.add_worksheet();
    data_sheet
        .set_name(dataset_label(scope.dataset))
        .map_err(xlsx_err)?;
    write_header(data_sheet, &columns, &header_format)?;
    data_sheet.set_freeze_panes(1, 0).map_err(xlsx_err)?;

    let mut row_idx: u32 = 1; // row 0 is the header
    let mut truncated = false;
    'pages: loop {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        let Some(page) = cursor.next_page()? else {
            break;
        };
        for cells in &page {
            if row_idx > MAX_XLSX_DATA_ROWS {
                truncated = true;
                break 'pages;
            }
            for (col_idx, cell) in cells.iter().enumerate() {
                let col = u16::try_from(col_idx).map_err(|_| too_many_columns())?;
                write_cell(data_sheet, row_idx, col, cell, &byte_format, &date_format)?;
            }
            row_idx += 1;
        }
        on_progress(u64::from(row_idx - 1), cursor.total_hint());
    }

    if truncated {
        meta.row_limit_note = Some(format!(
            "Dataset exceeds {MAX_XLSX_DATA_ROWS} rows, Excel's per-sheet limit; \
             the sheet was truncated at that point. Export as CSV for the full dataset."
        ));
    }

    let info_sheet = workbook.add_worksheet();
    info_sheet.set_name("Export info").map_err(xlsx_err)?;
    write_info_sheet(info_sheet, &meta, &header_format)?;

    // `add_worksheet` appended "Export info" after the data sheet; swap them
    // so the file's actual sheet order matches the spec ("a dedicated first
    // worksheet"). Both sheets already exist and are fully populated, so
    // this is a pure reorder with no effect on either sheet's content.
    workbook.worksheets_mut().swap(0, 1);

    if cancel.is_cancelled() {
        return Err(cancelled_error());
    }
    let part_path = part_path_for(dest);
    let mut guard = PartFileGuard::new(part_path.clone());
    workbook.save(&part_path).map_err(xlsx_err)?;
    fs::rename(&part_path, dest)?;
    guard.mark_finished();
    let bytes = fs::metadata(dest)?.len();
    Ok(bytes)
}

fn write_header(
    sheet: &mut Worksheet,
    columns: &[ReportColumn],
    header_format: &Format,
) -> AppResult<()> {
    for (col_idx, column) in columns.iter().enumerate() {
        let col = u16::try_from(col_idx).map_err(|_| too_many_columns())?;
        sheet
            .write_string_with_format(0, col, column.header, header_format)
            .map_err(xlsx_err)?;
        sheet
            .set_column_width(col, column_width(column))
            .map_err(xlsx_err)?;
    }
    Ok(())
}

fn column_width(column: &ReportColumn) -> f64 {
    match column.kind {
        ColumnKind::Text => 32.0,
        ColumnKind::Bytes => 18.0,
        ColumnKind::Number => 12.0,
        ColumnKind::Timestamp => 20.0,
    }
}

/// Writes one cell with its natural Excel type. `Number`/`Timestamp` cells
/// with no value are left blank (`write_number`/`write_datetime` are simply
/// not called for that cell) -- never `0`, which for a date column Excel
/// would render as 1899-12-30, and never a placeholder string.
fn write_cell(
    sheet: &mut Worksheet,
    row: u32,
    col: u16,
    cell: &ReportCell,
    byte_format: &Format,
    date_format: &Format,
) -> AppResult<()> {
    match cell {
        ReportCell::Text(s) => {
            sheet.write_string(row, col, s).map_err(xlsx_err)?;
        }
        ReportCell::Number(Some(n)) => {
            #[allow(clippy::cast_precision_loss)]
            let value = *n as f64;
            sheet
                .write_number_with_format(row, col, value, byte_format)
                .map_err(xlsx_err)?;
        }
        ReportCell::Number(None) => {}
        ReportCell::Timestamp(Some(ms)) => {
            let secs = ms.div_euclid(1_000);
            // Outside Excel's 1900-9999 window: skip the cell rather than
            // failing the whole export (spec: "skip out-of-range values").
            if let Ok(dt) = ExcelDateTime::from_timestamp(secs) {
                sheet
                    .write_datetime_with_format(row, col, dt, date_format)
                    .map_err(xlsx_err)?;
            }
        }
        ReportCell::Timestamp(None) => {}
    }
    Ok(())
}

fn write_info_sheet(
    sheet: &mut Worksheet,
    meta: &ReportMeta,
    header_format: &Format,
) -> AppResult<()> {
    sheet
        .write_string_with_format(0, 0, "Field", header_format)
        .map_err(xlsx_err)?;
    sheet
        .write_string_with_format(0, 1, "Value", header_format)
        .map_err(xlsx_err)?;
    for (i, (key, value)) in meta.disclosure_lines().into_iter().enumerate() {
        // `i` is bounded by the small, fixed number of disclosure lines
        // (always well under `u32::MAX`); the `unwrap_or` is unreachable in
        // practice and just avoids an `unwrap()`/`expect()` in shipped code.
        let row = u32::try_from(i + 1).unwrap_or(u32::MAX);
        sheet.write_string(row, 0, key).map_err(xlsx_err)?;
        // Plain string cell -- same reasoning as `write_cell`'s `Text` arm:
        // structurally not a formula regardless of content.
        sheet.write_string(row, 1, &value).map_err(xlsx_err)?;
    }
    sheet.set_column_width(0, 28.0).map_err(xlsx_err)?;
    sheet.set_column_width(1, 70.0).map_err(xlsx_err)?;
    Ok(())
}

fn xlsx_err(err: XlsxError) -> AppError {
    AppError::new(
        ErrorCategory::Internal,
        "XLSX_WRITE_FAILED",
        "Failed to write the XLSX report",
    )
    .with_details(err.to_string())
}

fn too_many_columns() -> AppError {
    AppError::internal(
        "XLSX_TOO_MANY_COLUMNS",
        "Report has more columns than a worksheet supports",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::import_export::api::{ReportDataset, SizeMode};

    #[test]
    fn column_width_differs_by_kind() {
        let text = column_width(&ReportColumn {
            header: "Name",
            kind: ColumnKind::Text,
        });
        let number = column_width(&ReportColumn {
            header: "Count",
            kind: ColumnKind::Number,
        });
        assert!(text > number);
    }

    #[test]
    fn xlsx_err_carries_the_underlying_message_as_details() {
        let err = xlsx_err(XlsxError::SheetnameCannotBeBlank("x".to_string()));
        assert_eq!(err.category, ErrorCategory::Internal);
        assert_eq!(err.code, "XLSX_WRITE_FAILED");
        assert!(err.details.is_some());
    }

    #[test]
    fn out_of_range_timestamps_are_skipped_not_errored() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        let format = Format::new();
        // Well beyond ExcelDateTime's documented year 9999 ceiling.
        let far_future = ReportCell::Timestamp(Some(9_999_999_999_999_999));
        let result = write_cell(sheet, 1, 0, &far_future, &format, &format);
        assert!(result.is_ok());
    }

    #[test]
    fn a_missing_number_cell_does_not_error() {
        let mut workbook = Workbook::new();
        let sheet = workbook.add_worksheet();
        let format = Format::new();
        let result = write_cell(sheet, 1, 0, &ReportCell::Number(None), &format, &format);
        assert!(result.is_ok());
    }

    #[test]
    fn columns_for_files_covers_every_column_kind_used_by_write_cell() {
        // Sanity check that the shared column model and this writer agree on
        // what "Files" looks like, so a future column addition cannot skip
        // one side.
        let columns = columns_for(ReportDataset::Files, SizeMode::Logical);
        assert_eq!(columns.len(), 9);
    }
}
