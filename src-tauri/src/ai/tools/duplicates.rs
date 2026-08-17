//! `duplicate_summary` and `duplicate_group`.
//!
//! Duplicate results live in their own per-run database, not in the per-scan
//! index and not behind `QueryService` (ADR-009 decision 1) — which is why the
//! AI module's permitted dependency set had to widen to reach them (ADR-014
//! decision 1).
//!
//! Neither tool emits a chip: the workspace views a chip can address are the
//! scan views, and duplicates are a separate area with their own run ids.

use std::sync::Arc;

use serde_json::{json, Value};

use crate::domain::{DuplicateRunId, ScanId};
use crate::error::AppResult;
use crate::query::PageRequest;

use super::limits::{self, clamp_offset, clamp_rows, MAX_TOOL_RESULT_BYTES, MAX_TOOL_ROWS};
use super::rows::{duplicate_file_row, duplicate_group_row};
use super::scope::require_scan;
use super::{
    object_schema, optional_str, optional_u32, optional_u64, required_str, AiToolContext,
    ToolOutcome,
};
use crate::ai::ReadOnlyTool;

fn run_facts(summary: &crate::duplicates::DuplicateRunSummary) -> Value {
    let run = &summary.run;
    json!({
        "runId": run.run_id,
        "state": run.state,
        "scope": run.scope_summary,
        "scopeCount": run.scope_count,
        "minSizeBytes": run.min_size_bytes,
        "verifiedByteForByte": run.verify_bytes,
        "groupCount": run.progress.group_count,
        "duplicateFiles": run.progress.duplicate_files,
        // ADR-009 decision 7: what keeping one copy of each group would free.
        // Not a recommendation, and no member is ranked or preselected.
        "recoverableBytes": run.progress.redundant_bytes,
        "failureCount": run.progress.failure_count,
        "stillRunning": summary.phase.is_some(),
    })
}

// ---------------------------------------------------------------------------
// duplicate_summary
// ---------------------------------------------------------------------------

pub struct DuplicateSummaryTool {
    ctx: Arc<AiToolContext>,
}

impl DuplicateSummaryTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for DuplicateSummaryTool {
    fn name(&self) -> &'static str {
        "duplicate_summary"
    }

    fn description(&self) -> &'static str {
        "Results of duplicate detection: how many groups of identical files were found and how \
         many bytes keeping one copy of each would free. Call with no runId to list the runs that \
         exist. Duplicate detection is a separate operation the user starts explicitly — if no run \
         exists, that means it has not been run, not that there are no duplicates."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "runId": {
                    "type": "string",
                    "description": "Duplicate run to describe. Omit to list every run.",
                },
                "scanId": {
                    "type": "string",
                    "description": "Scan the question is about, so the answer can say whether \
                                    duplicate detection is available for it.",
                },
            }),
            &[],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        if let Some(run_id) = optional_str(&args, "runId") {
            let summary = self
                .ctx
                .duplicates
                .run_summary(&DuplicateRunId::new(run_id))?;
            let groups = self.ctx.duplicates.groups(
                &summary.run.run_id,
                PageRequest {
                    offset: 0,
                    limit: clamp_rows(None),
                },
            )?;
            let fitted = limits::fit_rows(
                groups.items.iter().map(duplicate_group_row).collect(),
                MAX_TOOL_RESULT_BYTES,
            );
            return Ok(ToolOutcome::plain(json!({
                "available": true,
                "run": run_facts(&summary),
                "largestGroups": fitted.rows,
                "truncated": fitted.truncated(),
            })));
        }

        let runs = self.ctx.duplicates.list_runs()?;
        if runs.is_empty() {
            // Absence of a run is absence of evidence. Saying "no duplicates"
            // here would claim access to something never indexed (FR-1106).
            let mut reason =
                "Duplicate detection has not been run. It is a separate operation the \
                              user starts explicitly, so nothing is known about duplicates yet."
                    .to_string();
            if let Some(scan_id) = optional_str(&args, "scanId") {
                let scan = require_scan(&self.ctx, &ScanId::new(scan_id))?;
                if scan.source == crate::domain::ScanSource::Imported {
                    reason = "This scan was imported from an .omniscan package, which does not \
                              carry duplicate results. Duplicate detection would have to be run \
                              locally against it."
                        .to_string();
                }
            }
            return Ok(ToolOutcome::plain(json!({
                "available": false,
                "reason": reason,
                "runs": [],
            })));
        }

        let rows: Vec<Value> = runs
            .iter()
            .take(MAX_TOOL_ROWS as usize)
            .map(run_facts)
            .collect();
        let fitted = limits::fit_rows(rows, MAX_TOOL_RESULT_BYTES);
        Ok(ToolOutcome::plain(json!({
            "available": true,
            "runs": fitted.rows,
            "totalRuns": runs.len(),
            "truncated": fitted.truncated() || runs.len() > MAX_TOOL_ROWS as usize,
        })))
    }
}

// ---------------------------------------------------------------------------
// duplicate_group
// ---------------------------------------------------------------------------

pub struct DuplicateGroupTool {
    ctx: Arc<AiToolContext>,
}

impl DuplicateGroupTool {
    pub fn new(ctx: Arc<AiToolContext>) -> Self {
        Self { ctx }
    }
}

impl ReadOnlyTool for DuplicateGroupTool {
    fn name(&self) -> &'static str {
        "duplicate_group"
    }

    fn description(&self) -> &'static str {
        "The files in one duplicate group: every path holding identical content, with its owner \
         and modification time. The members are listed as found; none is marked as the one to keep."
    }

    fn parameters(&self) -> Value {
        object_schema(
            json!({
                "runId": { "type": "string", "description": "Duplicate run the group belongs to." },
                "groupId": { "type": "integer", "minimum": 1 },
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
            &["runId", "groupId"],
        )
    }

    fn call(&self, args: Value) -> AppResult<ToolOutcome> {
        let run_id = DuplicateRunId::new(required_str(&args, "runId")?);
        let group_id = args
            .get("groupId")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or_else(|| {
                super::arg_error("`groupId` is required and must be a positive integer")
            })?;
        let page = PageRequest {
            offset: clamp_offset(optional_u64(&args, "offset")),
            limit: clamp_rows(optional_u32(&args, "limit")),
        };
        let members = self.ctx.duplicates.group_files(&run_id, group_id, page)?;
        let fitted = limits::fit_rows(
            members.items.iter().map(duplicate_file_row).collect(),
            MAX_TOOL_RESULT_BYTES,
        );
        Ok(ToolOutcome::plain(json!({
            "runId": run_id,
            "groupId": group_id,
            "members": fitted.rows,
            "totalMembers": members.total,
            "offset": members.offset,
            "truncated": fitted.truncated(),
        })))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::ai::tools::testing;

    #[test]
    fn no_run_reports_unavailability_rather_than_zero_duplicates() {
        let ctx = Arc::new(testing::context());
        let out = DuplicateSummaryTool::new(ctx).call(json!({})).unwrap();
        assert_eq!(out.result["available"], false);
        let reason = out.result["reason"].as_str().unwrap();
        assert!(reason.contains("has not been run"));
        // The distinction the model must be able to draw.
        assert!(!reason.contains("no duplicates"));
    }

    #[test]
    fn an_imported_scan_says_why_duplicates_are_unavailable_for_it() {
        let ctx = Arc::new(testing::imported_context());
        let out = DuplicateSummaryTool::new(ctx)
            .call(json!({ "scanId": testing::SCAN_ID }))
            .unwrap();
        assert_eq!(out.result["available"], false);
        assert!(out.result["reason"].as_str().unwrap().contains(".omniscan"));
    }

    #[test]
    fn a_run_is_summarised_without_its_content_hashes() {
        let ctx = Arc::new(testing::context_with_duplicates());
        let out = DuplicateSummaryTool::new(ctx)
            .call(json!({ "runId": testing::RUN_ID }))
            .unwrap();
        assert_eq!(out.result["available"], true);
        assert_eq!(out.result["run"]["groupCount"], 2);
        assert_eq!(out.result["run"]["recoverableBytes"], 300);
        let text = serde_json::to_string(&out.result).unwrap();
        assert!(!text.contains("contentHash"));
        assert!(!text.to_lowercase().contains("safe to delete"));
    }

    #[test]
    fn listing_runs_reports_them_all() {
        let ctx = Arc::new(testing::context_with_duplicates());
        let out = DuplicateSummaryTool::new(ctx).call(json!({})).unwrap();
        assert_eq!(out.result["available"], true);
        assert_eq!(out.result["totalRuns"], 1);
    }

    #[test]
    fn group_members_are_listed_without_ranking_any_of_them() {
        let ctx = Arc::new(testing::context_with_duplicates());
        let out = DuplicateGroupTool::new(ctx)
            .call(json!({ "runId": testing::RUN_ID, "groupId": 1 }))
            .unwrap();
        let members = out.result["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        for member in members {
            assert!(member["path"].is_string());
            assert!(member.get("keep").is_none());
            assert!(member.get("recommended").is_none());
        }
    }

    #[test]
    fn a_non_positive_group_id_is_refused() {
        let ctx = Arc::new(testing::context_with_duplicates());
        let tool = DuplicateGroupTool::new(ctx);
        for bad in [json!(0), json!(-3), json!("one")] {
            let err = tool
                .call(json!({ "runId": testing::RUN_ID, "groupId": bad }))
                .unwrap_err();
            assert_eq!(err.code, "AI_TOOL_ARGUMENTS");
        }
    }
}
