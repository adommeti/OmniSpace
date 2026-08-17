//! `search_files` and `scan_error_summary`.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::domain::{ObjectType, ScanId};
use crate::error::AppResult;
use crate::query::{NodeFilter, NodeSortKey, PageRequest, SearchRequest, SortDirection, SortSpec};

use super::limits::{self, clamp_offset, clamp_rows, MAX_TOOL_RESULT_BYTES, MAX_TOOL_ROWS};
use super::rows::{file_row, scan_error_row};
use super::scope::{capacity, is_partial, require_scan, resolve_scope};
use super::{
    arg_error, object_schema, optional_bool, optional_str, optional_str_list, optional_u32,
    optional_u64, required_str, scan_id_property, scope_path_property, AiToolContext, ChipView,
    ToolChip, ToolOutcome,
};
use crate::ai::ReadOnlyTool;

const MS_PER_DAY: i64 = 86_400_000;

fn days_before(now_ms: i64, days: u32) -> i64 {
    now_ms.saturating_sub(i64::from(days).saturating_mul(MS_PER_DAY))
}

fn parse_enum<T: serde::de::DeserializeOwned>(raw: &str, what: &str) -> AppResult<T> {
    serde_json::from_value::<T>(Value::String(raw.to_string()))
        .map_err(|_| arg_error(format!("`{raw}` is not a valid {what}")))
}

// ---------------------------------------------------------------------------
// search_files
// ---------------------------------------------------------------------------

pub struct SearchFilesTool {
    ctx: Arc<AiToolContext>,
}

impl SearchFilesTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for SearchFilesTool {
    fn name(&self) -> &'static str {
        "search_files"
    }

    fn description(&self) -> &'static str {
        "Find files and folders matching AND-combined criteria: location, name substring, \
         extension, size range, age, owner, or whether the scanner hit an error on them. \
         Prefer pathStartsWith, extensions and size or age bounds — those use the index. \
         nameContains scans every row in scope, so use it only when nothing else narrows the \
         question."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "scanId": scan_id_property(),
                "scopePath": scope_path_property(),
                "nameContains": {
                    "type": "string",
                    "description": "Case-insensitive substring of the file name. Slow: not indexed.",
                },
                "pathStartsWith": {
                    "type": "string",
                    "description": "Path prefix. Indexed and much cheaper than nameContains.",
                },
                "extensions": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 200,
                    "description": "Lower-case extensions without the dot. Use \"\" for files with no extension.",
                },
                "objectTypes": {
                    "type": "array",
                    "items": { "enum": ["file", "directory", "reparsePoint", "other"] },
                    "description": "Omit for everything.",
                },
                "minSizeBytes": { "type": "integer", "minimum": 0 },
                "maxSizeBytes": { "type": "integer", "minimum": 0 },
                "modifiedMoreThanDaysAgo": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Only files last modified longer ago than this.",
                },
                "modifiedWithinDays": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Only files modified within this many days.",
                },
                "ownerSids": {
                    "type": "array",
                    "items": { "type": "string" },
                    "maxItems": 200,
                },
                "hasErrors": {
                    "type": "boolean",
                    "description": "True for only nodes the scanner failed on; false to exclude them.",
                },
                "sortBy": {
                    "enum": ["name", "logicalSize", "allocatedSize", "modifiedAt", "createdAt", "extension", "path"],
                },
                "sortDirection": { "enum": ["asc", "desc"] },
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_TOOL_ROWS,
                    "description": format!("Rows to return (default 20, maximum {MAX_TOOL_ROWS})."),
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": limits::MAX_TOOL_OFFSET,
                    "description": "Rows to skip, for paging through a long result.",
                },
                "includeTotals": {
                    "type": "boolean",
                    "description": "Also count and sum every match. Expensive: it scans the whole \
                                    scope. Off by default; ask for it only when the total is the answer.",
                },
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

        let mut object_types = Vec::new();
        for raw in optional_str_list(&args, "objectTypes") {
            object_types.push(parse_enum::<ObjectType>(&raw, "object type")?);
        }
        let modified_more_than = optional_u32(&args, "modifiedMoreThanDaysAgo");
        let modified_within = optional_u32(&args, "modifiedWithinDays");

        let filter = NodeFilter {
            scope: scope.node_id,
            path_starts_with: optional_str(&args, "pathStartsWith"),
            name_contains: optional_str(&args, "nameContains"),
            extensions: optional_str_list(&args, "extensions"),
            object_types,
            min_logical_size: optional_u64(&args, "minSizeBytes"),
            max_logical_size: optional_u64(&args, "maxSizeBytes"),
            // "Older than N days" is an upper bound on the modification time.
            modified_before: modified_more_than.map(|d| days_before(self.ctx.now_ms, d)),
            modified_after: modified_within.map(|d| days_before(self.ctx.now_ms, d)),
            owner_sids: optional_str_list(&args, "ownerSids"),
            has_errors: optional_bool(&args, "hasErrors"),
            ..NodeFilter::default()
        };

        let sort = SortSpec {
            key: match optional_str(&args, "sortBy") {
                Some(raw) => parse_enum::<NodeSortKey>(&raw, "sort key")?,
                None => NodeSortKey::LogicalSize,
            },
            direction: match optional_str(&args, "sortDirection") {
                Some(raw) => parse_enum::<SortDirection>(&raw, "sort direction")?,
                None => SortDirection::Desc,
            },
        };

        let limit = clamp_rows(optional_u32(&args, "limit"));
        let offset = clamp_offset(optional_u64(&args, "offset"));
        let request = SearchRequest {
            filter: filter.clone(),
            sort,
            page: PageRequest { offset, limit },
            // An unLIMITed COUNT(*) plus three SUMs over every matching row is
            // the most expensive thing reachable from here, so it is opt-in.
            include_totals: optional_bool(&args, "includeTotals").unwrap_or(false),
        };
        let found = self.ctx.query.search_nodes(&scan_id, &request)?;
        let fitted = limits::fit_rows(
            found.page.items.iter().map(file_row).collect(),
            MAX_TOOL_RESULT_BYTES,
        );

        let mut result = json!({
            "scopePath": scope.display_path,
            "matches": fitted.rows,
            "offset": offset,
            "truncated": fitted.truncated(),
            "partial": found.page.partial || is_partial(scan.state),
        });
        if let Some(totals) = found.totals {
            result["totals"] = json!({
                "matchedFiles": totals.matched,
                "capacity": capacity(
                    totals.logical_bytes,
                    totals.allocated_bytes_known,
                    totals.allocated_unknown_count,
                ),
            });
        }

        let label = match (&filter.name_contains, filter.extensions.first()) {
            (Some(text), _) => format!("Search · {text}"),
            (None, Some(ext)) => format!("Search · .{ext}"),
            _ => "Search".to_string(),
        };
        let mut chip = ToolChip::new(label, scan_id, ChipView::Files).with_scope(scope.node_id);
        if let Some(text) = &filter.name_contains {
            chip = chip.with_param("q", text.clone());
        }
        if !filter.extensions.is_empty() {
            chip = chip.with_param("ext", filter.extensions.join(","));
        }
        if let Some(min) = filter.min_logical_size {
            chip = chip.with_param("min", min.to_string());
        }
        if let Some(max) = filter.max_logical_size {
            chip = chip.with_param("max", max.to_string());
        }
        if let Some(days) = modified_more_than {
            chip = chip.with_param("older", days.to_string());
        }
        if let Some(days) = modified_within {
            chip = chip.with_param("newer", days.to_string());
        }
        Ok(ToolOutcome::with_chip(result, chip))
    }
}

// ---------------------------------------------------------------------------
// scan_error_summary
// ---------------------------------------------------------------------------

pub struct ScanErrorSummaryTool {
    ctx: Arc<AiToolContext>,
}

impl ScanErrorSummaryTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for ScanErrorSummaryTool {
    fn name(&self) -> &'static str {
        "scan_error_summary"
    }

    fn description(&self) -> &'static str {
        "Paths the scanner could not read, and why. These are gaps in the index: anything under an \
         unreadable folder is missing from every other answer, so check this before describing a \
         scan as complete."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "scanId": scan_id_property(),
                "limit": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_TOOL_ROWS,
                },
                "offset": {
                    "type": "integer",
                    "minimum": 0,
                    "maximum": limits::MAX_TOOL_OFFSET,
                },
            }),
            &["scanId"],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        let scan_id = ScanId::new(required_str(&args, "scanId")?);
        let scan = require_scan(&self.ctx, &scan_id)?;
        let page = PageRequest {
            offset: clamp_offset(optional_u64(&args, "offset")),
            limit: clamp_rows(optional_u32(&args, "limit")),
        };
        let found = self.ctx.query.scan_errors(&scan_id, page)?;
        let fitted = limits::fit_rows(
            found.items.iter().map(scan_error_row).collect(),
            MAX_TOOL_RESULT_BYTES,
        );
        let result = json!({
            "scanRoot": scan.display_path,
            "errors": fitted.rows,
            "totalErrors": found.total,
            "offset": found.offset,
            "truncated": fitted.truncated(),
            "partial": found.partial || is_partial(scan.state),
        });
        let chip = ToolChip::new("Scan errors", scan_id, ChipView::Errors);
        Ok(ToolOutcome::with_chip(result, chip))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ai::tools::testing;

    fn search(args: Value) -> ToolOutcome {
        let ctx = Arc::new(testing::context());
        SearchFilesTool::new(ctx).call(args).unwrap()
    }

    #[test]
    fn totals_are_off_unless_asked_for() {
        let out = search(json!({ "scanId": testing::SCAN_ID }));
        assert!(out.result.get("totals").is_none());
        let out = search(json!({ "scanId": testing::SCAN_ID, "includeTotals": true }));
        assert!(out.result["totals"]["matchedFiles"].as_u64().unwrap() > 0);
    }

    #[test]
    fn an_extension_filter_narrows_the_result_and_labels_the_chip() {
        let ctx = Arc::new(testing::context());
        let ext = testing::some_extension(&ctx, &testing::scan_id());
        let out = search(json!({ "scanId": testing::SCAN_ID, "extensions": [ext.clone()] }));
        let matches = out.result["matches"].as_array().unwrap();
        assert!(!matches.is_empty());
        for entry in matches {
            assert_eq!(entry["extension"].as_str().unwrap(), ext);
        }
        let chip = out.chip.unwrap();
        assert_eq!(chip.label, format!("Search · .{ext}"));
        assert!(chip.params.contains(&("ext".into(), ext)));
    }

    #[test]
    fn the_row_limit_is_clamped_and_the_offset_ceiling_is_enforced() {
        let out = search(json!({ "scanId": testing::SCAN_ID, "limit": 9_999 }));
        assert!(out.result["matches"].as_array().unwrap().len() <= MAX_TOOL_ROWS as usize);
        // A deep offset walks N rows in SQLite; nothing downstream bounds it.
        let out = search(json!({ "scanId": testing::SCAN_ID, "offset": 9_000_000_000u64 }));
        assert_eq!(out.result["offset"], limits::MAX_TOOL_OFFSET);
    }

    #[test]
    fn size_bounds_are_applied_and_reach_the_chip() {
        let out = search(json!({
            "scanId": testing::SCAN_ID,
            "minSizeBytes": 1,
            "objectTypes": ["file"],
        }));
        for entry in out.result["matches"].as_array().unwrap() {
            assert!(entry["logicalBytes"].as_u64().unwrap() >= 1);
            assert_eq!(entry["objectType"], "file");
        }
        assert!(out
            .chip
            .unwrap()
            .params
            .contains(&("min".into(), "1".into())));
    }

    #[test]
    fn age_bounds_resolve_against_the_supplied_clock() {
        let out = search(json!({
            "scanId": testing::SCAN_ID,
            "modifiedMoreThanDaysAgo": 0,
            "objectTypes": ["file"],
        }));
        // Everything in the fixture predates the fixed `now`, so a zero-day
        // "older than" bound matches, and it matches identically every run.
        let again = search(json!({
            "scanId": testing::SCAN_ID,
            "modifiedMoreThanDaysAgo": 0,
            "objectTypes": ["file"],
        }));
        assert_eq!(out.result["matches"], again.result["matches"]);
    }

    #[test]
    fn a_bad_enum_value_is_a_typed_argument_error_not_a_panic() {
        let ctx = Arc::new(testing::context());
        let tool = SearchFilesTool::new(ctx);
        for bad in [
            json!({ "scanId": testing::SCAN_ID, "objectTypes": ["folder"] }),
            json!({ "scanId": testing::SCAN_ID, "sortBy": "size" }),
            json!({ "scanId": testing::SCAN_ID, "sortDirection": "sideways" }),
        ] {
            assert_eq!(tool.call(bad).unwrap_err().code, "AI_TOOL_ARGUMENTS");
        }
    }

    #[test]
    fn search_never_accepts_anything_resembling_sql() {
        let ctx = Arc::new(testing::context());
        let schema = SearchFilesTool::new(ctx).parameters();
        let text = serde_json::to_string(&schema).unwrap().to_lowercase();
        for forbidden in ["sql", "\"where\"", "orderby", "\"query\":", "raw"] {
            assert!(!text.contains(forbidden), "schema mentions {forbidden}");
        }
        assert_eq!(schema["additionalProperties"], false);
    }

    #[test]
    fn scan_errors_report_the_total_even_when_the_page_is_short() {
        let ctx = Arc::new(testing::context());
        let out = ScanErrorSummaryTool::new(ctx)
            .call(json!({ "scanId": testing::SCAN_ID, "limit": 1 }))
            .unwrap();
        assert!(out.result["errors"].as_array().unwrap().len() <= 1);
        assert!(out.result["totalErrors"].as_u64().unwrap() > 0);
        assert_eq!(out.chip.unwrap().view, ChipView::Errors);
    }
}
