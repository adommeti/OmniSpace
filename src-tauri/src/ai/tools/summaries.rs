//! `scan_summary`, `scope_summary` and `compare_scopes`.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::domain::ScanId;
use crate::error::AppResult;

use super::limits::{self, MAX_TOOL_RESULT_BYTES, MAX_TOOL_ROWS};
use super::scope::{capacity, is_partial, require_scan, resolve_scope, scan_facts};
use super::{
    arg_error, object_schema, optional_str, required_str, scan_id_property, scope_path_property,
    AiToolContext, ChipView, ToolChip, ToolOutcome,
};
use crate::ai::ReadOnlyTool;

// ---------------------------------------------------------------------------
// scan_summary
// ---------------------------------------------------------------------------

pub struct ScanSummaryTool {
    ctx: Arc<AiToolContext>,
}

impl ScanSummaryTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for ScanSummaryTool {
    fn name(&self) -> &'static str {
        "scan_summary"
    }

    fn description(&self) -> &'static str {
        "Facts about a scan: its root path, when it ran, whether it finished, whether it is an \
         imported offline snapshot, and its totals. Call with no scanId to list every scan \
         available. Always call this before answering, so the answer can state which scan and \
         which point in time it describes."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "scanId": {
                    "type": "string",
                    "description": "Scan to describe. Omit to list all scans.",
                },
            }),
            &[],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        match optional_str(&args, "scanId") {
            Some(id) => {
                let scan_id = ScanId::new(id);
                let scan = require_scan(&self.ctx, &scan_id)?;
                let result = json!({
                    "scan": scan_facts(&scan),
                    "capacity": capacity(scan.logical_bytes, scan.allocated_bytes.unwrap_or(0),
                                         u64::from(scan.allocated_bytes.is_none())),
                });
                let chip = ToolChip::new(
                    format!("Scan · {}", scan.display_name),
                    scan.scan_id.clone(),
                    ChipView::Overview,
                );
                Ok(ToolOutcome::with_chip(result, chip))
            }
            None => {
                let scans = self.ctx.scans.list_scans()?;
                let total = scans.len();
                let rows: Vec<Value> = scans
                    .iter()
                    .take(MAX_TOOL_ROWS as usize)
                    .map(scan_facts)
                    .collect();
                let fitted = limits::fit_rows(rows, MAX_TOOL_RESULT_BYTES);
                Ok(ToolOutcome::plain(json!({
                    "scans": fitted.rows,
                    "totalScans": total,
                    "truncated": fitted.truncated() || total > MAX_TOOL_ROWS as usize,
                })))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// scope_summary
// ---------------------------------------------------------------------------

pub struct ScopeSummaryTool {
    ctx: Arc<AiToolContext>,
}

impl ScopeSummaryTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for ScopeSummaryTool {
    fn name(&self) -> &'static str {
        "scope_summary"
    }

    fn description(&self) -> &'static str {
        "Totals for one folder subtree, or for the whole scan when scopePath is omitted: file and \
         folder counts, logical and allocated bytes, error count, and hard-link accounting. \
         Allocated bytes are exact only when allocatedUnknownCount is zero."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "scanId": scan_id_property(),
                "scopePath": scope_path_property(),
            }),
            &["scanId"],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        let scan_id = ScanId::new(required_str(&args, "scanId")?);
        let scan = require_scan(&self.ctx, &scan_id)?;
        let scope = resolve_scope(
            &self.ctx,
            &scan,
            optional_str(&args, "scopePath").as_deref(),
        )?;
        let summary = self.ctx.query.scope_summary(&scan_id, scope.node_id)?;

        let result = json!({
            "scan": scan_facts(&scan),
            "scopePath": scope.display_path,
            "fileCount": summary.file_count,
            "folderCount": summary.folder_count,
            "capacity": capacity(
                summary.logical_bytes,
                summary.allocated_bytes_known,
                summary.allocated_unknown_count,
            ),
            "errorCount": summary.error_count,
            "newestModifiedAt": summary.newest_modified_at
                .map(crate::scan::time::iso8601_utc),
            "hardLinks": {
                "entries": summary.hard_links.link_entries,
                "unresolvedEntries": summary.hard_links.unresolved_entries,
                "doubleCountedEntries": summary.hard_links.extra_entries,
                "doubleCountedLogicalBytes": summary.hard_links.extra_logical_bytes,
                "doubleCountedAllocatedBytes": summary.hard_links.extra_allocated_bytes,
            },
            // Numbers from a scan that has not finished will change.
            "partial": summary.partial || is_partial(scan.state),
        });
        let chip = ToolChip::new(
            format!("Overview · {}", short_path(&scope.display_path)),
            scan_id,
            ChipView::Overview,
        )
        .with_scope(scope.node_id);
        Ok(ToolOutcome::with_chip(result, chip))
    }
}

// ---------------------------------------------------------------------------
// compare_scopes
// ---------------------------------------------------------------------------

pub struct CompareScopesTool {
    ctx: Arc<AiToolContext>,
}

impl CompareScopesTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }

    fn side(&self, args: &Value, key: &str) -> AppResult<(Value, String)> {
        let side = args
            .get(key)
            .ok_or_else(|| arg_error(format!("`{key}` is required")))?;
        let scan_id = ScanId::new(required_str(side, "scanId")?);
        let scan = require_scan(&self.ctx, &scan_id)?;
        let scope = resolve_scope(&self.ctx, &scan, optional_str(side, "scopePath").as_deref())?;
        let summary = self.ctx.query.scope_summary(&scan_id, scope.node_id)?;
        let described = json!({
            "scanId": scan_id,
            "scanRoot": scan.display_path,
            "scopePath": scope.display_path,
            "fileCount": summary.file_count,
            "folderCount": summary.folder_count,
            "capacity": capacity(
                summary.logical_bytes,
                summary.allocated_bytes_known,
                summary.allocated_unknown_count,
            ),
            "errorCount": summary.error_count,
            "partial": summary.partial || is_partial(scan.state),
        });
        Ok((described, scope.display_path))
    }
}

fn signed_delta(left: u64, right: u64) -> i128 {
    i128::from(right) - i128::from(left)
}

impl ReadOnlyTool for CompareScopesTool {
    fn name(&self) -> &'static str {
        "compare_scopes"
    }

    fn description(&self) -> &'static str {
        "Compare two folders, which may be in different scans, and report the difference in file \
         count, folder count and bytes. Deltas are right minus left. Use this rather than calling \
         scope_summary twice and subtracting."
    }

    fn parameters(&self) -> Value {
        let side = json!({
            "type": "object",
            "properties": {
                "scanId": scan_id_property(),
                "scopePath": scope_path_property(),
            },
            "required": ["scanId"],
            "additionalProperties": false,
        });
        object_schema(json!({ "left": side, "right": side }), &["left", "right"])
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        let (left, _) = self.side(&args, "left")?;
        let (right, _) = self.side(&args, "right")?;

        let number = |side: &Value, path: &[&str]| -> u64 {
            let mut cursor = side;
            for key in path {
                cursor = &cursor[*key];
            }
            cursor.as_u64().unwrap_or(0)
        };

        let result = json!({
            "left": left,
            "right": right,
            "delta": {
                "fileCount": signed_delta(number(&left, &["fileCount"]), number(&right, &["fileCount"])).to_string(),
                "folderCount": signed_delta(number(&left, &["folderCount"]), number(&right, &["folderCount"])).to_string(),
                "logicalBytes": signed_delta(
                    number(&left, &["capacity", "logicalBytes"]),
                    number(&right, &["capacity", "logicalBytes"]),
                ).to_string(),
            },
            // Comparing a moving scan against a finished one compares two
            // different moments, which the answer has to say out loud.
            "eitherSidePartial": left["partial"].as_bool().unwrap_or(false)
                || right["partial"].as_bool().unwrap_or(false),
        });
        Ok(ToolOutcome::plain(result))
    }
}

/// Last path component, for a chip label that fits.
fn short_path(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .find(|segment| !segment.is_empty())
        .unwrap_or(path)
        .to_string()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ai::tools::testing;

    #[test]
    fn scan_summary_without_an_id_lists_every_scan() {
        let ctx = Arc::new(testing::context());
        let tool = ScanSummaryTool::new(ctx);
        let out = tool.call(json!({})).unwrap();
        assert_eq!(out.result["totalScans"], 1);
        assert_eq!(out.result["scans"][0]["rootPath"], testing::ROOT);
        assert!(out.chip.is_none());
    }

    #[test]
    fn scan_summary_states_root_time_and_completeness() {
        let ctx = Arc::new(testing::context());
        let tool = ScanSummaryTool::new(ctx);
        let out = tool.call(json!({ "scanId": testing::SCAN_ID })).unwrap();
        let scan = &out.result["scan"];
        assert_eq!(scan["rootPath"], testing::ROOT);
        assert!(scan["startedAt"].is_string());
        assert_eq!(scan["incomplete"], false);
        assert_eq!(scan["imported"], false);
        assert_eq!(out.chip.unwrap().view, ChipView::Overview);
    }

    #[test]
    fn scope_summary_reports_the_whole_scan_when_no_path_is_given() {
        let ctx = Arc::new(testing::context());
        let tool = ScopeSummaryTool::new(Arc::clone(&ctx));
        let out = tool.call(json!({ "scanId": testing::SCAN_ID })).unwrap();
        assert_eq!(out.result["scopePath"], testing::ROOT);
        assert!(out.result["fileCount"].as_u64().unwrap() > 0);
        // The known/unknown split survives into the tool result.
        assert!(out.result["capacity"]["allocatedIsExact"].is_boolean());
        let chip = out.chip.unwrap();
        assert!(
            chip.params.is_empty(),
            "whole-scan chip carries no scope param"
        );
    }

    #[test]
    fn scope_summary_scopes_to_a_directory_and_the_chip_carries_its_node() {
        let ctx = Arc::new(testing::context());
        let dir = testing::some_directory(&ctx, &testing::scan_id());
        let tool = ScopeSummaryTool::new(Arc::clone(&ctx));
        let out = tool
            .call(json!({ "scanId": testing::SCAN_ID, "scopePath": dir }))
            .unwrap();
        assert_eq!(out.result["scopePath"], dir);
        let chip = out.chip.unwrap();
        assert_eq!(chip.params.len(), 1);
        assert_eq!(chip.params[0].0, "scope");
    }

    #[test]
    fn a_missing_scan_id_is_a_typed_argument_error() {
        let ctx = Arc::new(testing::context());
        let tool = ScopeSummaryTool::new(ctx);
        assert_eq!(tool.call(json!({})).unwrap_err().code, "AI_TOOL_ARGUMENTS");
    }

    #[test]
    fn compare_scopes_reports_deltas_right_minus_left() {
        let ctx = Arc::new(testing::context());
        let dir = testing::some_directory(&ctx, &testing::scan_id());
        let tool = CompareScopesTool::new(Arc::clone(&ctx));
        let out = tool
            .call(json!({
                "left": { "scanId": testing::SCAN_ID, "scopePath": dir },
                "right": { "scanId": testing::SCAN_ID },
            }))
            .unwrap();
        let left_files = out.result["left"]["fileCount"].as_u64().unwrap();
        let right_files = out.result["right"]["fileCount"].as_u64().unwrap();
        let delta: i128 = out.result["delta"]["fileCount"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(delta, i128::from(right_files) - i128::from(left_files));
        assert!(delta > 0, "the whole scan holds more than one subtree");
    }

    #[test]
    fn compare_scopes_needs_both_sides() {
        let ctx = Arc::new(testing::context());
        let tool = CompareScopesTool::new(ctx);
        let err = tool
            .call(json!({ "left": { "scanId": testing::SCAN_ID } }))
            .unwrap_err();
        assert_eq!(err.code, "AI_TOOL_ARGUMENTS");
    }

    #[test]
    fn chip_labels_use_the_last_path_segment() {
        assert_eq!(short_path("D:\\Data\\Projects"), "Projects");
        assert_eq!(short_path("D:\\Data\\Projects\\"), "Projects");
        assert_eq!(short_path("D:"), "D:");
    }
}
