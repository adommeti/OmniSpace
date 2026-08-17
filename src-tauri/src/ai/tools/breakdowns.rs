//! `largest_files`, `extension_breakdown`, `age_breakdown`, `owner_breakdown`.
//!
//! Every one of these is a `GROUP BY` over the whole scope: the row limit
//! bounds what comes back, never the work SQLite does. They are cheap on a
//! finalized scan because the covering indexes exist, and expensive on a
//! running one because they do not — which is why the results say whether the
//! scan was still moving.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::domain::ScanId;
use crate::error::AppResult;
use crate::query::{AgeBreakdownRequest, OwnerBreakdownRequest, DEFAULT_AGE_THRESHOLDS_DAYS};

use super::limits::{self, clamp_rows, MAX_TOOL_RESULT_BYTES, MAX_TOOL_ROWS};
use super::rows::{age_bucket_row, extension_row, file_row, owner_row};
use super::scope::{is_partial, require_scan, resolve_scope};
use super::{
    object_schema, optional_str, optional_u32, required_str, scan_id_property, scope_path_property,
    AiToolContext, ChipView, ToolChip, ToolOutcome,
};
use crate::ai::ReadOnlyTool;

/// Files unmodified for this long count as stale unless the caller says
/// otherwise. Matches the analytics default (PRD FR-500).
const DEFAULT_STALE_AFTER_DAYS: u32 = 365;

fn limit_property(what: &str) -> Value {
    json!({
        "type": "integer",
        "minimum": 1,
        "maximum": MAX_TOOL_ROWS,
        "description": format!("How many {what} to return (default 20, maximum {MAX_TOOL_ROWS})."),
    })
}

/// Shared preamble: validate the scan, resolve the scope, note completeness.
struct Target {
    scan_id: ScanId,
    scope: super::scope::ResolvedScope,
    partial: bool,
}

fn target(ctx: &AiToolContext, args: &Value) -> AppResult<Target> {
    let scan_id = ScanId::new(required_str(args, "scanId")?);
    let scan = require_scan(ctx, &scan_id)?;
    let scope = resolve_scope(ctx, &scan, optional_str(args, "scopePath").as_deref())?;
    Ok(Target {
        partial: is_partial(scan.state),
        scan_id,
        scope,
    })
}

fn short_path(path: &str) -> String {
    path.rsplit(['\\', '/'])
        .find(|segment| !segment.is_empty())
        .unwrap_or(path)
        .to_string()
}

// ---------------------------------------------------------------------------
// largest_files
// ---------------------------------------------------------------------------

pub struct LargestFilesTool {
    ctx: Arc<AiToolContext>,
}

impl LargestFilesTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for LargestFilesTool {
    fn name(&self) -> &'static str {
        "largest_files"
    }

    fn description(&self) -> &'static str {
        "The biggest files in a scan or folder subtree, largest first, with their paths, owners \
         and modification times."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "scanId": scan_id_property(),
                "scopePath": scope_path_property(),
                "limit": limit_property("files"),
            }),
            &["scanId"],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        let target = target(&self.ctx, &args)?;
        let limit = clamp_rows(optional_u32(&args, "limit"));
        let found = self
            .ctx
            .query
            .largest_files(&target.scan_id, target.scope.node_id, limit)?;
        let fitted = limits::fit_rows(
            found.items.iter().map(file_row).collect(),
            MAX_TOOL_RESULT_BYTES,
        );
        let result = json!({
            "scopePath": target.scope.display_path,
            "files": fitted.rows,
            "truncated": fitted.truncated(),
            "droppedForSize": fitted.dropped,
            "partial": found.partial || target.partial,
        });
        let chip = ToolChip::new(
            format!("Largest files · top {limit}"),
            target.scan_id,
            ChipView::Files,
        )
        .with_scope(target.scope.node_id)
        .with_param("sort", "logicalSize")
        .with_param("dir", "desc");
        Ok(ToolOutcome::with_chip(result, chip))
    }
}

// ---------------------------------------------------------------------------
// extension_breakdown
// ---------------------------------------------------------------------------

pub struct ExtensionBreakdownTool {
    ctx: Arc<AiToolContext>,
}

impl ExtensionBreakdownTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for ExtensionBreakdownTool {
    fn name(&self) -> &'static str {
        "extension_breakdown"
    }

    fn description(&self) -> &'static str {
        "How space divides by file extension in a scan or folder subtree, biggest first. An \
         extension of null means files with no extension."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "scanId": scan_id_property(),
                "scopePath": scope_path_property(),
                "limit": limit_property("extensions"),
            }),
            &["scanId"],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        let target = target(&self.ctx, &args)?;
        let limit = clamp_rows(optional_u32(&args, "limit"));
        let found =
            self.ctx
                .query
                .extension_breakdown(&target.scan_id, target.scope.node_id, limit)?;
        let fitted = limits::fit_rows(
            found.items.iter().map(extension_row).collect(),
            MAX_TOOL_RESULT_BYTES,
        );
        let result = json!({
            "scopePath": target.scope.display_path,
            "extensions": fitted.rows,
            "truncated": fitted.truncated(),
            "partial": found.partial || target.partial,
        });
        let chip = ToolChip::new("Extension breakdown", target.scan_id, ChipView::Extensions)
            .with_scope(target.scope.node_id);
        Ok(ToolOutcome::with_chip(result, chip))
    }
}

// ---------------------------------------------------------------------------
// age_breakdown
// ---------------------------------------------------------------------------

pub struct AgeBreakdownTool {
    ctx: Arc<AiToolContext>,
}

impl AgeBreakdownTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for AgeBreakdownTool {
    fn name(&self) -> &'static str {
        "age_breakdown"
    }

    fn description(&self) -> &'static str {
        "How space divides by how long ago files were last modified. Buckets default to 30, 90, \
         365 and 730 days. Files with no recorded modification time are counted separately rather \
         than placed in a bucket."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "scanId": scan_id_property(),
                "scopePath": scope_path_property(),
                "thresholdsDays": {
                    "type": "array",
                    "items": { "type": "integer", "minimum": 1 },
                    "maxItems": 12,
                    "description": "Ascending bucket boundaries in days. Omit for 30/90/365/730.",
                },
            }),
            &["scanId"],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        let target = target(&self.ctx, &args)?;
        let thresholds: Vec<u32> = args
            .get("thresholdsDays")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|v| v.min(u64::from(u32::MAX)) as u32)
                    .collect()
            })
            .unwrap_or_default();
        let request = AgeBreakdownRequest {
            scope: target.scope.node_id,
            thresholds_days: thresholds.clone(),
            // Supplied by the caller, never read from the clock here, so the
            // same fixture question has the same answer (ADR-003 decision 5).
            now: self.ctx.now_ms,
        };
        let found = self.ctx.query.age_breakdown(&target.scan_id, &request)?;
        let result = json!({
            "scopePath": target.scope.display_path,
            "asOf": crate::scan::time::iso8601_utc(self.ctx.now_ms),
            "buckets": found.buckets.iter().map(age_bucket_row).collect::<Vec<_>>(),
            "unknownModifiedTime": {
                "fileCount": found.unknown_file_count,
                "logicalBytes": found.unknown_logical_bytes,
            },
            "partial": found.partial || target.partial,
        });
        let oldest = thresholds
            .last()
            .copied()
            .unwrap_or_else(|| DEFAULT_AGE_THRESHOLDS_DAYS[DEFAULT_AGE_THRESHOLDS_DAYS.len() - 1]);
        let chip = ToolChip::new(
            format!("Age analysis · {oldest}d"),
            target.scan_id,
            ChipView::Age,
        )
        .with_scope(target.scope.node_id)
        .with_param("olderThan", oldest.to_string());
        Ok(ToolOutcome::with_chip(result, chip))
    }
}

// ---------------------------------------------------------------------------
// owner_breakdown
// ---------------------------------------------------------------------------

pub struct OwnerBreakdownTool {
    ctx: Arc<AiToolContext>,
}

impl OwnerBreakdownTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for OwnerBreakdownTool {
    fn name(&self) -> &'static str {
        "owner_breakdown"
    }

    fn description(&self) -> &'static str {
        "How space divides by file owner, biggest first, including how much of each owner's data \
         is stale. An ownerSid of null groups files whose owner was not collected — that is \
         missing data, not an unowned file. Owner information is only collected on Windows scans."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "scanId": scan_id_property(),
                "scopePath": scope_path_property(),
                "staleAfterDays": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Files unmodified for longer than this count as stale (default 365).",
                },
                "limit": limit_property("owners"),
            }),
            &["scanId"],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        let target = target(&self.ctx, &args)?;
        let stale_after_days =
            optional_u32(&args, "staleAfterDays").unwrap_or(DEFAULT_STALE_AFTER_DAYS);
        let limit = clamp_rows(optional_u32(&args, "limit"));
        let request = OwnerBreakdownRequest {
            scope: target.scope.node_id,
            stale_after_days,
            now: self.ctx.now_ms,
            limit,
        };
        let found = self.ctx.query.owner_breakdown(&target.scan_id, &request)?;
        let fitted = limits::fit_rows(
            found.items.iter().map(owner_row).collect(),
            MAX_TOOL_RESULT_BYTES,
        );
        let result = json!({
            "scopePath": target.scope.display_path,
            "asOf": crate::scan::time::iso8601_utc(self.ctx.now_ms),
            "staleAfterDays": stale_after_days,
            "owners": fitted.rows,
            "truncated": fitted.truncated(),
            "partial": found.partial || target.partial,
        });
        let chip = ToolChip::new(
            format!("Owner analysis · {stale_after_days}d"),
            target.scan_id,
            ChipView::Owners,
        )
        .with_scope(target.scope.node_id)
        .with_param("stale", stale_after_days.to_string());
        let _ = short_path(&target.scope.display_path);
        Ok(ToolOutcome::with_chip(result, chip))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ai::tools::testing;

    #[test]
    fn largest_files_are_ordered_and_bounded_by_the_tool_ceiling() {
        let ctx = Arc::new(testing::context());
        let tool = LargestFilesTool::new(ctx);
        let out = tool
            .call(json!({ "scanId": testing::SCAN_ID, "limit": 5 }))
            .unwrap();
        let files = out.result["files"].as_array().unwrap();
        assert_eq!(files.len(), 5);
        let sizes: Vec<u64> = files
            .iter()
            .map(|f| f["logicalBytes"].as_u64().unwrap())
            .collect();
        assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "not descending");
        assert!(files[0]["path"].is_string());
    }

    #[test]
    fn a_limit_above_the_ceiling_is_clamped_not_rejected() {
        let ctx = Arc::new(testing::context());
        let tool = LargestFilesTool::new(ctx);
        let out = tool
            .call(json!({ "scanId": testing::SCAN_ID, "limit": 100_000 }))
            .unwrap();
        let files = out.result["files"].as_array().unwrap();
        assert!(files.len() <= MAX_TOOL_ROWS as usize);
    }

    #[test]
    fn the_largest_files_chip_sorts_the_files_view_by_size() {
        let ctx = Arc::new(testing::context());
        let tool = LargestFilesTool::new(ctx);
        let chip = tool
            .call(json!({ "scanId": testing::SCAN_ID }))
            .unwrap()
            .chip
            .unwrap();
        assert_eq!(chip.view, ChipView::Files);
        assert!(chip.params.contains(&("sort".into(), "logicalSize".into())));
        assert!(chip.params.contains(&("dir".into(), "desc".into())));
    }

    #[test]
    fn extension_breakdown_returns_rows_and_a_chip_to_the_extensions_view() {
        let ctx = Arc::new(testing::context());
        let tool = ExtensionBreakdownTool::new(ctx);
        let out = tool.call(json!({ "scanId": testing::SCAN_ID })).unwrap();
        assert!(!out.result["extensions"].as_array().unwrap().is_empty());
        assert_eq!(out.chip.unwrap().view, ChipView::Extensions);
    }

    #[test]
    fn age_breakdown_uses_the_supplied_clock_not_the_wall_clock() {
        let ctx = Arc::new(testing::context());
        let tool = AgeBreakdownTool::new(Arc::clone(&ctx));
        let first = tool.call(json!({ "scanId": testing::SCAN_ID })).unwrap();
        let second = tool.call(json!({ "scanId": testing::SCAN_ID })).unwrap();
        assert_eq!(first.result, second.result, "answer drifted between calls");
        assert_eq!(
            first.result["asOf"],
            crate::scan::time::iso8601_utc(testing::NOW_MS)
        );
        assert!(!first.result["buckets"].as_array().unwrap().is_empty());
    }

    #[test]
    fn age_buckets_honour_custom_thresholds_and_label_the_chip_with_the_oldest() {
        let ctx = Arc::new(testing::context());
        let tool = AgeBreakdownTool::new(ctx);
        let out = tool
            .call(json!({ "scanId": testing::SCAN_ID, "thresholdsDays": [7, 30] }))
            .unwrap();
        // Two thresholds produce three buckets: <7, 7..30, >=30.
        assert_eq!(out.result["buckets"].as_array().unwrap().len(), 3);
        let chip = out.chip.unwrap();
        assert_eq!(chip.label, "Age analysis · 30d");
        assert!(chip.params.contains(&("olderThan".into(), "30".into())));
    }

    #[test]
    fn owner_breakdown_defaults_to_a_year_and_labels_the_chip_that_way() {
        let ctx = Arc::new(testing::context());
        let tool = OwnerBreakdownTool::new(ctx);
        let out = tool.call(json!({ "scanId": testing::SCAN_ID })).unwrap();
        assert_eq!(out.result["staleAfterDays"], 365);
        let chip = out.chip.unwrap();
        // The exact label UX_SPEC §11 gives as its example.
        assert_eq!(chip.label, "Owner analysis · 365d");
        assert_eq!(chip.view, ChipView::Owners);
    }

    #[test]
    fn owner_rows_keep_the_stale_split_that_the_question_is_usually_about() {
        let ctx = Arc::new(testing::context());
        let tool = OwnerBreakdownTool::new(ctx);
        let out = tool
            .call(json!({ "scanId": testing::SCAN_ID, "staleAfterDays": 1 }))
            .unwrap();
        let owners = out.result["owners"].as_array().unwrap();
        assert!(!owners.is_empty());
        for owner in owners {
            assert!(owner["staleFileCount"].is_u64());
            assert!(owner["staleLogicalBytes"].is_u64());
        }
    }

    #[test]
    fn an_unknown_scope_path_fails_rather_than_silently_widening_to_the_scan() {
        let ctx = Arc::new(testing::context());
        let tool = LargestFilesTool::new(ctx);
        let err = tool
            .call(json!({ "scanId": testing::SCAN_ID, "scopePath": "D:\\Nope" }))
            .unwrap_err();
        assert_eq!(err.code, "AI_TOOL_SCOPE_NOT_FOUND");
    }
}
