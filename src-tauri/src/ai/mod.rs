//! AI analyst service (ARCHITECTURE.md §19). Read-only by construction: this
//! module depends on `query` and never on `operations`.
//!
//! * `config` — non-secret provider settings and the credential-store keys.
//! * `provider` — the provider-agnostic discovery/chat abstraction.
//! * `synthetic` — the Synthetic (OpenAI-compatible) HTTP client.
//! * `fake` — scripted provider for tests; no socket is ever opened.
//! * `service` — configuration + secret handling, the only holder of the key.
//!
//! The tool registry below stays empty until the analyst phase; when it fills,
//! it can only ever hold read-only query tools.

use crate::error::AppResult;

pub mod config;
pub mod fake;
pub mod provider;
pub mod service;
pub mod synthetic;

pub use config::{AiProviderConfig, SuggestedModel, API_KEY_SECRET, SECRET_SERVICE};
pub use provider::{
    AiProvider, CancelToken, ChatCompletion, ChatMessage, ChatRequest, ChatSink, DiscardSink,
    ModelInfo, ProviderCredentials, SecretString,
};
pub use service::{AiConnectionTest, AiService, AiSettingsPatch, AiStatus};

/// A deterministic, read-only tool the model may call. Tools receive typed,
/// validated arguments (never raw SQL) and return bounded JSON.
pub trait ReadOnlyTool: Send + Sync {
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn call(&self, args: serde_json::Value) -> AppResult<serde_json::Value>;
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
        fn call(&self, args: serde_json::Value) -> AppResult<serde_json::Value> {
            Ok(args)
        }
    }

    #[test]
    fn registry_lookup() {
        let mut reg = ReadOnlyToolRegistry::default();
        reg.register(Box::new(Echo));
        assert_eq!(reg.names(), vec!["echo"]);
        assert!(reg.get("echo").is_some());
        assert!(reg.get("delete_files").is_none());
    }
}
