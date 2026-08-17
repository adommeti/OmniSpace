//! CSV report writer (ADR-012 decisions 6, 8, 9; PRD FR-1005).
//!
//! The disclosure block (scan root, scan time, partial/completed state, size
//! mode, active filters) is a `#`-prefixed comment preamble, followed by a
//! blank line, the header row, then data. Every untrusted string cell --
//! names, paths, owner SIDs, error messages, and the disclosure values
//! themselves -- passes through [`neutralise`], the single choke point for
//! CSV's formula-injection defence, before RFC 4180 quoting is applied.

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use crate::domain::CancellationToken;
use crate::error::AppResult;
use crate::import_export::api::ReportScope;
use crate::query::QueryService;

use super::{
    cancelled_error, columns_for, part_path_for, DatasetCursor, PartFileGuard, ReportCell,
    ReportMeta,
};

/// A string cell is prefixed with a literal apostrophe when it begins with a
/// character a spreadsheet would otherwise treat as a formula opener. Every
/// spreadsheet reads a leading `'` as "this is text" and does not display
/// it, so the visible content is unchanged while the injection vector closes
/// (ADR-012 decision 6, the OWASP CSV-injection character set).
///
/// This is the *only* place that decision is implemented; every text cell in
/// this writer -- data or disclosure -- is routed through it.
fn neutralise(text: &str) -> String {
    let starts_dangerous = text
        .chars()
        .next()
        .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r'));
    if starts_dangerous {
        format!("'{text}")
    } else {
        text.to_string()
    }
}

/// RFC 4180 field quoting: a field containing a comma, double quote, CR or
/// LF is wrapped in double quotes with internal quotes doubled.
fn quote_field(field: &str) -> String {
    if field.contains(['"', ',', '\n', '\r']) {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Renders one cell to its final CSV text: untrusted text goes through
/// [`neutralise`] then [`quote_field`]; numbers and timestamps are computed
/// text (never attacker-controlled), quoted defensively but never
/// neutralised beyond what `neutralise` would do to a normal ISO string
/// (harmless, since none of them can start with a trigger character in the
/// common case -- except a negative year, which is exactly why timestamps
/// still go through `neutralise`, not just numbers).
fn render_cell(cell: &ReportCell) -> String {
    match cell {
        ReportCell::Text(s) => quote_field(&neutralise(s)),
        ReportCell::Number(Some(n)) => n.to_string(),
        ReportCell::Number(None) => String::new(),
        ReportCell::Timestamp(Some(ms)) => quote_field(&neutralise(&super::utc_iso_from_ms(*ms))),
        ReportCell::Timestamp(None) => String::new(),
    }
}

fn write_line<W: Write>(w: &mut W, fields: &[String]) -> io::Result<()> {
    w.write_all(fields.join(",").as_bytes())?;
    w.write_all(b"\r\n")
}

fn write_preamble<W: Write>(w: &mut W, meta: &ReportMeta) -> io::Result<()> {
    for (key, value) in meta.disclosure_lines() {
        w.write_all(format!("# {key}: {}\r\n", neutralise(&value)).as_bytes())?;
    }
    w.write_all(b"\r\n")
}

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

    let (mut cursor, meta) = DatasetCursor::new(query, scope)?;
    let columns = columns_for(scope.dataset, scope.size_mode);
    let total_hint = cursor.total_hint();

    let part_path = part_path_for(dest);
    let mut guard = PartFileGuard::new(part_path.clone());
    let file = fs::File::create(&part_path)?;
    let mut w = BufWriter::new(file);

    write_preamble(&mut w, &meta)?;
    let header: Vec<String> = columns.iter().map(|c| quote_field(c.header)).collect();
    write_line(&mut w, &header)?;

    let mut rows_written: u64 = 0;
    loop {
        if cancel.is_cancelled() {
            // `w`/`guard` drop here: the buffered writer's file handle
            // closes and the guard removes the half-written `.part` file,
            // so the destination path is left untouched.
            return Err(cancelled_error());
        }
        let Some(page) = cursor.next_page()? else {
            break;
        };
        for row in &page {
            let rendered: Vec<String> = row.iter().map(render_cell).collect();
            write_line(&mut w, &rendered)?;
            rows_written += 1;
        }
        on_progress(rows_written, total_hint);
    }

    w.flush()?;
    drop(w);
    fs::rename(&part_path, dest)?;
    guard.mark_finished();
    let bytes = fs::metadata(dest)?.len();
    Ok(bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn neutralise_prefixes_every_owasp_formula_opener_and_leaves_safe_text_alone() {
        for dangerous in ["=SUM(A1)", "+1+1", "-1", "@cmd", "\ttab", "\rcr"] {
            let out = neutralise(dangerous);
            assert!(out.starts_with('\''), "{dangerous:?} -> {out:?}");
            assert_eq!(&out[1..], dangerous);
        }
        for safe in ["normal.txt", "", "a=b", "100"] {
            assert_eq!(neutralise(safe), safe);
        }
    }

    #[test]
    fn the_calc_payload_is_neutralised_with_exactly_one_leading_apostrophe() {
        let payload = "=cmd|' /C calc'!A0";
        let out = neutralise(payload);
        assert_eq!(out, format!("'{payload}"));
    }

    #[test]
    fn rfc4180_quoting_covers_comma_quote_and_newline() {
        assert_eq!(quote_field("a,b"), "\"a,b\"");
        assert_eq!(quote_field("a\"b"), "\"a\"\"b\"");
        assert_eq!(quote_field("a\nb"), "\"a\nb\"");
        assert_eq!(quote_field("a\rb"), "\"a\rb\"");
        assert_eq!(quote_field("plain"), "plain");
    }

    #[test]
    fn render_cell_neutralises_then_quotes_untrusted_text() {
        // A field that is both a formula opener and needs RFC 4180 quoting
        // (it contains a comma): the apostrophe goes on first, then the
        // whole thing -- apostrophe included -- gets quoted because the
        // comma is still there.
        let cell = ReportCell::Text("=A1,B1".to_string());
        assert_eq!(render_cell(&cell), "\"'=A1,B1\"");
    }

    #[test]
    fn number_and_timestamp_cells_render_empty_when_absent() {
        assert_eq!(render_cell(&ReportCell::Number(None)), "");
        assert_eq!(render_cell(&ReportCell::Timestamp(None)), "");
        assert_eq!(render_cell(&ReportCell::Number(Some(42))), "42");
    }
}
