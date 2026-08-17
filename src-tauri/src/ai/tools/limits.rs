//! Result ceilings for AI tool calls (ADR-014 decision 4).
//!
//! These are deliberately far tighter than the UI's ceilings. A virtualised
//! grid can render a thousand rows usefully; a model cannot. It can only be
//! made slower, more expensive and less accurate by them, so the tool layer
//! caps rows, bytes per result, bytes per turn, and the length of the agent
//! loop itself.

use serde_json::Value;

/// Rows any single tool returns.
pub const MAX_TOOL_ROWS: u32 = 100;
/// Rows a tool returns when the model does not ask for a specific number.
pub const DEFAULT_TOOL_ROWS: u32 = 20;
/// Serialised JSON bytes of one tool result.
pub const MAX_TOOL_RESULT_BYTES: usize = 64 * 1024;
/// Serialised JSON bytes of every tool result in one turn.
pub const MAX_TOOL_RESULT_TOTAL_BYTES: usize = 128 * 1024;
/// Tool calls the agent loop will service before it answers with what it has.
pub const MAX_TOOL_CALLS_PER_TURN: usize = 8;
/// `PageRequest::offset` is an unclamped `u64` that reaches `LIMIT ? OFFSET ?`.
/// It is the only caller-controlled unbounded input in the query surface.
pub const MAX_TOOL_OFFSET: u64 = 10_000;

pub fn clamp_rows(requested: Option<u32>) -> u32 {
    requested
        .unwrap_or(DEFAULT_TOOL_ROWS)
        .clamp(1, MAX_TOOL_ROWS)
}

pub fn clamp_offset(requested: Option<u64>) -> u64 {
    requested.unwrap_or(0).min(MAX_TOOL_OFFSET)
}

/// How many rows survived the byte budget, and how many were dropped.
pub struct Fitted {
    pub rows: Vec<Value>,
    pub dropped: usize,
}

impl Fitted {
    pub fn truncated(&self) -> bool {
        self.dropped > 0
    }
}

/// Keep whole rows until `budget` bytes of serialised JSON are used up.
///
/// Truncation happens at a row boundary and the count that was dropped is
/// reported, so the caller can tell the model its list is partial instead of
/// letting it present a cut-off list as complete.
pub fn fit_rows(rows: Vec<Value>, budget: usize) -> Fitted {
    let mut used = 0usize;
    let mut kept: Vec<Value> = Vec::new();
    let total = rows.len();
    for row in rows {
        let cost = serde_json::to_string(&row).map(|s| s.len()).unwrap_or(0) + 1;
        if !kept.is_empty() && used + cost > budget {
            let dropped = total - kept.len();
            return Fitted {
                rows: kept,
                dropped,
            };
        }
        used += cost;
        kept.push(row);
    }
    Fitted {
        rows: kept,
        dropped: 0,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_and_offsets_are_clamped_to_the_tool_ceilings() {
        assert_eq!(clamp_rows(None), DEFAULT_TOOL_ROWS);
        assert_eq!(clamp_rows(Some(0)), 1);
        assert_eq!(clamp_rows(Some(5_000)), MAX_TOOL_ROWS);
        assert_eq!(clamp_offset(None), 0);
        assert_eq!(clamp_offset(Some(u64::MAX)), MAX_TOOL_OFFSET);
    }

    #[test]
    fn fitting_drops_whole_rows_and_reports_the_count() {
        let rows: Vec<Value> = (0..10).map(|i| json!({ "path": format!("{i}") })).collect();
        let fitted = fit_rows(rows, 10_000);
        assert_eq!(fitted.rows.len(), 10);
        assert!(!fitted.truncated());

        let rows: Vec<Value> = (0..10).map(|i| json!({ "path": format!("{i}") })).collect();
        let fitted = fit_rows(rows, 40);
        assert!(fitted.truncated());
        assert_eq!(fitted.rows.len() + fitted.dropped, 10);
        // Whatever survived is still valid JSON objects, never a split row.
        assert!(fitted.rows.iter().all(|r| r.get("path").is_some()));
    }

    #[test]
    fn one_oversized_row_is_kept_rather_than_returning_nothing() {
        let big = json!({ "path": "x".repeat(500) });
        let fitted = fit_rows(vec![big], 10);
        assert_eq!(fitted.rows.len(), 1);
        assert!(!fitted.truncated());
    }
}
