//! The read-only AI tool registry (PRD FR-1104, ARCHITECTURE.md §19, ADR-014).
//!
//! Every tool here validates its scan and scope, carries row and byte limits,
//! returns typed JSON, and never accepts raw SQL. What makes that a guarantee
//! rather than a habit is [`AiToolContext`]: it holds three narrow read seams
//! and has no field through which `operations` is reachable, so a tool that
//! mutates the filesystem cannot be written here without first changing this
//! type (ADR-014 decision 2).
//!
//! Contrast `AppState`, which holds `Arc<OperationManager>`. Handing tools the
//! whole application state would have made the read-only claim a convention
//! enforced by review; handing them these three traits makes it a type error.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::domain::{DuplicateRunId, NodeId, ScanId};
use crate::duplicates::{DuplicateFileEntry, DuplicateGroupEntry, DuplicateRunSummary};
use crate::error::{AppError, AppResult};
use crate::query::{Page, PageRequest, QueryService};
use crate::scan::ScanSummary;

pub mod breakdowns;
pub mod duplicates;
pub mod limits;
pub mod rows;
pub mod scope;
pub mod search;
pub mod summaries;

pub use limits::{
    MAX_TOOL_CALLS_PER_TURN, MAX_TOOL_OFFSET, MAX_TOOL_RESULT_BYTES, MAX_TOOL_RESULT_TOTAL_BYTES,
    MAX_TOOL_ROWS,
};

use super::{ReadOnlyTool, ReadOnlyToolRegistry};

// ---------------------------------------------------------------------------
// The narrow read seams
// ---------------------------------------------------------------------------

/// Scan registry reads. Deliberately not `ScanManager`, which can also cancel,
/// pause and resume.
pub trait ScanRegistry: Send + Sync {
    fn list_scans(&self) -> AppResult<Vec<ScanSummary>>;
    fn scan(&self, scan_id: &ScanId) -> AppResult<ScanSummary>;
}

/// Duplicate-run reads. Deliberately not `DuplicateManager`, which can also
/// start, cancel and delete runs.
pub trait DuplicateReadApi: Send + Sync {
    fn list_runs(&self) -> AppResult<Vec<DuplicateRunSummary>>;
    fn run_summary(&self, run_id: &DuplicateRunId) -> AppResult<DuplicateRunSummary>;
    fn groups(
        &self,
        run_id: &DuplicateRunId,
        page: PageRequest,
    ) -> AppResult<Page<DuplicateGroupEntry>>;
    fn group_files(
        &self,
        run_id: &DuplicateRunId,
        group_id: i64,
        page: PageRequest,
    ) -> AppResult<Page<DuplicateFileEntry>>;
}

/// Everything the tools are allowed to touch.
///
/// `now_ms` is supplied per turn rather than read from the clock inside a tool:
/// age and staleness answers must be reproducible against a fixture, which they
/// are not if each call re-reads `SystemTime::now()` (ADR-003 decision 5).
#[derive(Clone)]
pub struct AiToolContext {
    pub query: Arc<dyn QueryService>,
    pub scans: Arc<dyn ScanRegistry>,
    pub duplicates: Arc<dyn DuplicateReadApi>,
    pub now_ms: i64,
}

impl AiToolContext {
    pub fn new(
        query: Arc<dyn QueryService>,
        scans: Arc<dyn ScanRegistry>,
        duplicates: Arc<dyn DuplicateReadApi>,
        now_ms: i64,
    ) -> Self {
        Self {
            query,
            scans,
            duplicates,
            now_ms,
        }
    }
}

// ---------------------------------------------------------------------------
// Tool results and the UI chip
// ---------------------------------------------------------------------------

/// The route a tool-use chip navigates to (UX_SPEC §11, ADR-007 decision 4).
///
/// Built backend-side from the *resolved* arguments, never from model output:
/// the model never sees a node id, so it cannot invent one, and the frontend
/// validates `view` against its own union before rendering a link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolChip {
    /// "Owner analysis · 365d" — label · parameter, per UX_SPEC §11.
    pub label: String,
    pub scan_id: ScanId,
    pub view: ChipView,
    /// Route query parameters; only the keys ADR-007 decision 4 defines.
    pub params: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChipView {
    Overview,
    Files,
    Treemap,
    Extensions,
    Age,
    Owners,
    Errors,
}

impl ToolChip {
    pub fn new(label: impl Into<String>, scan_id: ScanId, view: ChipView) -> Self {
        Self {
            label: label.into(),
            scan_id,
            view,
            params: Vec::new(),
        }
    }

    pub fn with_scope(mut self, scope: Option<NodeId>) -> Self {
        if let Some(id) = scope {
            self.params.push(("scope".into(), id.to_string()));
        }
        self
    }

    pub fn with_param(mut self, key: &str, value: impl Into<String>) -> Self {
        self.params.push((key.into(), value.into()));
        self
    }
}

/// One serviced tool call: what the model asked, what it was shown, and where
/// the user can go to see the same thing in the workspace.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolInvocation {
    pub tool: String,
    pub arguments: Value,
    pub result: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chip: Option<ToolChip>,
}

/// What a tool hands back: JSON for the model, plus an optional chip for the UI.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutcome {
    pub result: Value,
    pub chip: Option<ToolChip>,
}

impl ToolOutcome {
    pub fn plain(result: Value) -> Self {
        Self { result, chip: None }
    }

    pub fn with_chip(result: Value, chip: ToolChip) -> Self {
        Self {
            result,
            chip: Some(chip),
        }
    }
}

// ---------------------------------------------------------------------------
// Argument helpers
// ---------------------------------------------------------------------------

pub fn arg_error(message: impl Into<String>) -> AppError {
    AppError::validation("AI_TOOL_ARGUMENTS", message)
}

pub fn required_str(args: &Value, key: &str) -> AppResult<String> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string)
        .ok_or_else(|| {
            arg_error(format!(
                "`{key}` is required and must be a non-empty string"
            ))
        })
}

pub fn optional_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub fn optional_u32(args: &Value, key: &str) -> Option<u32> {
    args.get(key)
        .and_then(Value::as_u64)
        .map(|v| v.min(u64::from(u32::MAX)) as u32)
}

pub fn optional_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

pub fn optional_bool(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

pub fn optional_str_list(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// A JSON-Schema `object` node. Written by hand rather than derived: adding a
/// schema-generation crate to produce eleven small literals would be a new
/// dependency for no benefit.
pub fn object_schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// The `scanId` property every scan-scoped tool shares.
pub fn scan_id_property() -> Value {
    json!({
        "type": "string",
        "description": "Identifier of the scan to read, as reported by scan_summary.",
    })
}

/// The `scopePath` property. Tools take paths, never node ids: a node id is a
/// per-scan SQLite rowid that a model cannot know, and a guessed one silently
/// addresses the wrong directory instead of failing (ADR-014 decision 3).
pub fn scope_path_property() -> Value {
    json!({
        "type": "string",
        "description": "Optional directory path to restrict to, exactly as it appears in \
                        displayPath. Omit for the whole scan. Must name a directory that \
                        exists in the scan.",
    })
}

// ---------------------------------------------------------------------------
// Registry construction
// ---------------------------------------------------------------------------

/// Build the registry for one turn.
///
/// This is the only place tools are registered, and it takes an
/// [`AiToolContext`] — not `&AppState`. Every tool below is a `ReadOnlyTool`;
/// FR-1104's prohibited verbs (delete, recycle, move, copy, rename, archive,
/// shell, ACL, elevation) have no implementation to register.
pub fn build_registry(ctx: AiToolContext) -> ReadOnlyToolRegistry {
    let mut registry = ReadOnlyToolRegistry::default();
    let ctx = Arc::new(ctx);
    for tool in all_tools(&ctx) {
        registry.register(tool);
    }
    registry
}

fn all_tools(ctx: &Arc<AiToolContext>) -> Vec<Box<dyn ReadOnlyTool>> {
    vec![
        Box::new(summaries::ScanSummaryTool::new(Arc::clone(ctx))),
        Box::new(summaries::ScopeSummaryTool::new(Arc::clone(ctx))),
        Box::new(summaries::CompareScopesTool::new(Arc::clone(ctx))),
        Box::new(breakdowns::LargestFilesTool::new(Arc::clone(ctx))),
        Box::new(breakdowns::ExtensionBreakdownTool::new(Arc::clone(ctx))),
        Box::new(breakdowns::AgeBreakdownTool::new(Arc::clone(ctx))),
        Box::new(breakdowns::OwnerBreakdownTool::new(Arc::clone(ctx))),
        Box::new(search::SearchFilesTool::new(Arc::clone(ctx))),
        Box::new(search::ScanErrorSummaryTool::new(Arc::clone(ctx))),
        Box::new(duplicates::DuplicateSummaryTool::new(Arc::clone(ctx))),
        Box::new(duplicates::DuplicateGroupTool::new(Arc::clone(ctx))),
    ]
}

/// Tool names, for the provider request and for the assertions that prove the
/// registry holds nothing that mutates.
pub fn tool_names() -> Vec<&'static str> {
    vec![
        "scan_summary",
        "scope_summary",
        "compare_scopes",
        "largest_files",
        "extension_breakdown",
        "age_breakdown",
        "owner_breakdown",
        "search_files",
        "scan_error_summary",
        "duplicate_summary",
        "duplicate_group",
    ]
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub(crate) mod testing;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn the_registry_holds_exactly_the_documented_tools() {
        let registry = build_registry(testing::context());
        let mut names = registry.names();
        names.sort_unstable();
        let mut expected = tool_names();
        expected.sort_unstable();
        assert_eq!(names, expected);
        assert_eq!(names.len(), 11, "ARCHITECTURE.md §19 names eleven tools");
    }

    /// PRD FR-1104's prohibition list. The registry cannot hold these because
    /// no such tool exists to register — this asserts the outcome, and
    /// `tests/ai_isolation.rs` guards the module boundary that makes it true.
    #[test]
    fn no_registered_tool_can_mutate_anything() {
        let registry = build_registry(testing::context());
        let forbidden = [
            "delete",
            "recycle",
            "remove",
            "move",
            "copy",
            "rename",
            "archive",
            "zip",
            "shell",
            "exec",
            "execute",
            "powershell",
            "acl",
            "permission",
            "elevate",
            "admin",
            "write",
            "create",
            "update",
            "modify",
            "sql",
            "query_sql",
        ];
        for name in registry.names() {
            for verb in forbidden {
                assert!(
                    !name.contains(verb),
                    "tool `{name}` contains the prohibited verb `{verb}` (PRD FR-1104)"
                );
            }
        }
        for name in ["delete_files", "move_files", "execute_sql", "run_shell"] {
            assert!(registry.get(name).is_none());
        }
    }

    #[test]
    fn every_tool_declares_a_closed_object_schema_and_a_description() {
        let registry = build_registry(testing::context());
        for name in registry.names() {
            let tool = registry.get(name).unwrap();
            assert!(!tool.description().is_empty(), "{name} has no description");
            let schema = tool.parameters();
            assert_eq!(schema["type"], "object", "{name} schema is not an object");
            assert_eq!(
                schema["additionalProperties"], false,
                "{name} accepts unknown arguments"
            );
            assert!(schema["properties"].is_object(), "{name} has no properties");
        }
    }

    #[test]
    fn argument_helpers_reject_blank_and_wrong_typed_input() {
        let args = json!({ "scanId": "  ", "limit": 5, "flag": true, "list": ["a", "", " b "] });
        assert_eq!(
            required_str(&args, "scanId").unwrap_err().code,
            "AI_TOOL_ARGUMENTS"
        );
        assert_eq!(
            required_str(&args, "missing").unwrap_err().code,
            "AI_TOOL_ARGUMENTS"
        );
        assert_eq!(optional_str(&args, "scanId"), None);
        assert_eq!(optional_u32(&args, "limit"), Some(5));
        assert_eq!(optional_u32(&args, "flag"), None);
        assert_eq!(optional_bool(&args, "flag"), Some(true));
        assert_eq!(optional_str_list(&args, "list"), vec!["a", "b"]);
        assert!(optional_str_list(&args, "missing").is_empty());
    }
}
