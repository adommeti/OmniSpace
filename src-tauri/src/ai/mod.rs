//! AI analyst service (ARCHITECTURE.md §19). Read-only by construction: this
//! module depends on `query` and never on `operations`.
//!
//! * `config` — non-secret provider settings and the credential-store keys.
//! * `provider` — the provider-agnostic discovery/chat abstraction.
//! * `synthetic` — the Synthetic (OpenAI-compatible) HTTP client.
//! * `fake` — scripted provider for tests; no socket is ever opened.
//! * `service` — configuration + secret handling, the only holder of the key.
//! * `tools` — the read-only query tools the model may call.
//!
//! The registry below can only ever hold read-only query tools. What keeps
//! that true is not this comment: `tools::AiToolContext` is the only thing a
//! tool is constructed from, and it has no field through which `operations` is
//! reachable (ADR-014 decision 2).

use crate::error::AppResult;

pub mod analyst;
pub mod config;
pub mod events;
pub mod fake;
pub mod prompt;
pub mod provider;
pub mod service;
pub mod synthetic;
pub mod tools;

pub use analyst::{AnalystAnswer, AnalystSink, DiscardAnalystSink};
pub use config::{AiProviderConfig, SuggestedModel, API_KEY_SECRET, SECRET_SERVICE};
pub use events::{AiEvent, AiEventKind, AiEventSink, EmittingSink, NoopAiEvents};
pub use prompt::ChatContext;
pub use provider::{
    ai_error, AiProvider, CancelToken, ChatCompletion, ChatMessage, ChatRequest, ChatRole,
    ChatSink, DiscardSink, ModelInfo, ProviderCredentials, SecretString, ToolCall,
};
pub use service::{AiConnectionTest, AiService, AiSettingsPatch, AiStatus};
pub use tools::{AiToolContext, ChipView, ToolChip, ToolInvocation, ToolOutcome};

/// A deterministic, read-only tool the model may call. Tools receive typed,
/// validated arguments (never raw SQL) and return bounded JSON.
pub trait ReadOnlyTool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    /// JSON Schema for the arguments, sent to the provider so the model calls
    /// the tool with the right shape. Always a closed object: unknown keys are
    /// rejected rather than ignored.
    fn parameters(&self) -> serde_json::Value;
    fn call(&self, args: serde_json::Value) -> AppResult<ToolOutcome>;
}

/// Registry of read-only tools. There is deliberately no way to register a
/// tool backed by `operations::FileOperationService`.
#[derive(Default)]
pub struct ReadOnlyToolRegistry {
    tools: Vec<Box<dyn ReadOnlyTool>>,
}

impl ReadOnlyToolRegistry {
    pub fn register(&mut self, tool: Box<dyn ReadOnlyTool>) {
        self.tools.push(tool);
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.tools.iter().map(|t| t.name()).collect()
    }

    pub fn get(&self, name: &str) -> Option<&dyn ReadOnlyTool> {
        self.tools
            .iter()
            .find(|t| t.name() == name)
            .map(|t| t.as_ref())
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// The OpenAI-compatible `tools` array for a chat request.
    pub fn specs(&self) -> Vec<serde_json::Value> {
        self.tools
            .iter()
            .map(|tool| {
                serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": tool.name(),
                        "description": tool.description(),
                        "parameters": tool.parameters(),
                    },
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo;
    impl ReadOnlyTool for Echo {
        fn name(&self) -> &'static str {
            "echo"
        }
        fn description(&self) -> &'static str {
            "returns its input"
        }
        fn parameters(&self) -> serde_json::Value {
            serde_json::json!({ "type": "object", "properties": {}, "additionalProperties": false })
        }
        fn call(&self, args: serde_json::Value) -> AppResult<ToolOutcome> {
            Ok(ToolOutcome::plain(args))
        }
    }

    #[test]
    fn registry_lookup() {
        let mut reg = ReadOnlyToolRegistry::default();
        assert!(reg.is_empty());
        reg.register(Box::new(Echo));
        assert_eq!(reg.names(), vec!["echo"]);
        assert!(reg.get("echo").is_some());
        assert!(reg.get("delete_files").is_none());
    }

    #[test]
    fn specs_declare_each_tool_as_a_function_the_provider_understands() {
        let mut reg = ReadOnlyToolRegistry::default();
        reg.register(Box::new(Echo));
        let specs = reg.specs();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0]["type"], "function");
        assert_eq!(specs[0]["function"]["name"], "echo");
        assert!(specs[0]["function"]["parameters"].is_object());
    }
}
