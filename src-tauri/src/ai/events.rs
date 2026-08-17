//! Analyst events (ARCHITECTURE.md §21, ADR-014 decision 7).
//!
//! Two channels with one payload type, discriminated by `kind`, matching the
//! four domains that already stream this way. `ai://delta` carries answer text
//! and is high-frequency; `ai://state` carries every lifecycle transition and
//! each finished tool call. A client that only wants chips can subscribe to
//! `state` alone and never see a token.
//!
//! Payloads are bounded: a delta is one provider chunk, and a tool event
//! carries a result already capped by `tools::limits`.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::AppError;

use super::analyst::{AnalystAnswer, AnalystSink};
use super::tools::ToolInvocation;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiEventKind {
    Started,
    Delta,
    Tool,
    Completed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiEvent {
    pub kind: AiEventKind,
    /// Correlates every event of one question, so a client that starts a second
    /// question can tell the two streams apart.
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<ToolInvocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<AnalystAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<AppError>,
}

impl AiEvent {
    fn new(kind: AiEventKind, request_id: &str) -> Self {
        Self {
            kind,
            request_id: request_id.to_string(),
            text: None,
            tool: None,
            answer: None,
            error: None,
        }
    }

    pub fn started(request_id: &str) -> Self {
        Self::new(AiEventKind::Started, request_id)
    }

    pub fn delta(request_id: &str, text: impl Into<String>) -> Self {
        let mut event = Self::new(AiEventKind::Delta, request_id);
        event.text = Some(text.into());
        event
    }

    pub fn tool(request_id: &str, invocation: ToolInvocation) -> Self {
        let mut event = Self::new(AiEventKind::Tool, request_id);
        event.tool = Some(invocation);
        event
    }

    pub fn completed(request_id: &str, answer: AnalystAnswer) -> Self {
        let mut event = Self::new(AiEventKind::Completed, request_id);
        event.answer = Some(answer);
        event
    }

    pub fn failed(request_id: &str, error: AppError) -> Self {
        let mut event = Self::new(AiEventKind::Failed, request_id);
        event.error = Some(error);
        event
    }

    /// Deltas go to their own channel so a subscriber can take state
    /// transitions without the token firehose.
    pub fn channel(&self) -> &'static str {
        match self.kind {
            AiEventKind::Delta => "ai://delta",
            _ => "ai://state",
        }
    }
}

pub trait AiEventSink: Send + Sync {
    fn emit(&self, event: AiEvent);
}

/// Discards events. Used by tests and headless tools.
pub struct NoopAiEvents;

impl AiEventSink for NoopAiEvents {
    fn emit(&self, _event: AiEvent) {}
}

/// Collects events for assertions.
#[derive(Default)]
pub struct CollectingAiEvents(Mutex<Vec<AiEvent>>);

impl CollectingAiEvents {
    pub fn events(&self) -> Vec<AiEvent> {
        self.0
            .lock()
            .map(|events| events.clone())
            .unwrap_or_default()
    }
}

impl AiEventSink for CollectingAiEvents {
    fn emit(&self, event: AiEvent) {
        if let Ok(mut events) = self.0.lock() {
            events.push(event);
        }
    }
}

/// Adapts one question's progress onto an event sink.
pub struct EmittingSink<'a> {
    sink: &'a dyn AiEventSink,
    request_id: String,
}

impl<'a> EmittingSink<'a> {
    pub fn new(sink: &'a dyn AiEventSink, request_id: impl Into<String>) -> Self {
        Self {
            sink,
            request_id: request_id.into(),
        }
    }
}

impl AnalystSink for EmittingSink<'_> {
    fn delta(&self, text: &str) {
        self.sink.emit(AiEvent::delta(&self.request_id, text));
    }

    fn tool(&self, invocation: &ToolInvocation) {
        self.sink
            .emit(AiEvent::tool(&self.request_id, invocation.clone()));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    fn invocation() -> ToolInvocation {
        ToolInvocation {
            tool: "scan_summary".into(),
            arguments: json!({}),
            result: json!({ "ok": true }),
            chip: None,
        }
    }

    #[test]
    fn deltas_and_state_transitions_use_separate_channels() {
        assert_eq!(AiEvent::delta("r1", "hi").channel(), "ai://delta");
        assert_eq!(AiEvent::started("r1").channel(), "ai://state");
        assert_eq!(AiEvent::tool("r1", invocation()).channel(), "ai://state");
        assert_eq!(
            AiEvent::failed(
                "r1",
                AppError::validation("AI_EMPTY_QUESTION", "ask something")
            )
            .channel(),
            "ai://state"
        );
    }

    #[test]
    fn every_event_carries_the_request_id_it_belongs_to() {
        let events = [
            AiEvent::started("r7"),
            AiEvent::delta("r7", "x"),
            AiEvent::tool("r7", invocation()),
        ];
        assert!(events.iter().all(|e| e.request_id == "r7"));
    }

    #[test]
    fn absent_fields_are_omitted_from_the_wire_payload() {
        let text = serde_json::to_string(&AiEvent::started("r1")).unwrap();
        assert_eq!(text, r#"{"kind":"started","requestId":"r1"}"#);
    }

    #[test]
    fn the_emitting_sink_forwards_deltas_and_tools_in_order() {
        let collector = CollectingAiEvents::default();
        {
            let sink = EmittingSink::new(&collector, "r3");
            sink.delta("Hel");
            sink.tool(&invocation());
            sink.delta("lo");
        }
        let events = collector.events();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].text.as_deref(), Some("Hel"));
        assert_eq!(events[1].kind, AiEventKind::Tool);
        assert_eq!(events[1].tool.as_ref().unwrap().tool, "scan_summary");
        assert_eq!(events[2].text.as_deref(), Some("lo"));
    }
}
