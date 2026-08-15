//! AI analyst service (ARCHITECTURE.md §19). Read-only by construction:
//! this module depends on `query` and never on `operations`. Interface only in
//! Phase 00; the Synthetic client and tool registry land in the AI phase.

use serde::{Deserialize, Serialize};

use crate::error::AppResult;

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

/// Non-secret provider status exposed to the frontend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConfigurationStatus {
    pub configured: bool,
    pub base_url: Option<String>,
    pub selected_model: Option<String>,
    /// True when `base_url` is not HTTPS (development override).
    pub insecure_transport: bool,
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
