//! Scripted [`AiProvider`] used by every normal test (`.claude/rules/tests.md`:
//! "Mock AI provider for normal tests").
//!
//! It never opens a socket, records what it was called with — including the key
//! it was handed, so tests can assert the credential actually flows from the
//! secret store to the request — and can be told to fail.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use crate::error::{AppError, AppResult};

use super::provider::{
    cancelled_error, AiProvider, CancelToken, ChatCompletion, ChatMessage, ChatRequest, ChatSink,
    ModelInfo, ProviderCredentials, ToolCall,
};

/// One recorded call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedCall {
    pub base_url: String,
    /// The key as the provider received it. Only a test double stores this.
    pub api_key: String,
    /// `None` for discovery, the requested model for a chat.
    pub model: Option<String>,
    pub streamed: bool,
    /// Everything the request carried, so a test can assert what the grounding
    /// layer actually sent — including that no secret rode along in a message.
    pub messages: Vec<ChatMessage>,
    /// Names of the tools declared to the model on this call.
    pub declared_tools: Vec<String>,
}

#[derive(Default)]
struct FakeState {
    models: Vec<ModelInfo>,
    /// Chunks a chat call streams, joined to form the answer.
    answer_chunks: Vec<String>,
    /// Tool calls to emit, one entry per chat round. When this empties, the
    /// next round answers with `answer_chunks` — the same shape a real agent
    /// loop sees, so a scripted conversation terminates.
    scripted_tool_rounds: VecDeque<Vec<ToolCall>>,
    failure: Option<AppError>,
    calls: Vec<RecordedCall>,
}

/// In-process provider. Construct, script, share as `Arc<FakeProvider>`.
#[derive(Default)]
pub struct FakeProvider {
    state: Mutex<FakeState>,
}

impl FakeProvider {
    pub fn new() -> Self {
        Self::default()
    }

    /// A provider that discovers two `syn:` aliases and answers "ok".
    pub fn with_defaults() -> Self {
        let provider = Self::new();
        provider.set_models(vec![
            ModelInfo {
                id: "hf:zai-org/GLM-5.2".into(),
                context_length: Some(524_288),
                always_on: Some(true),
                provider: Some("synthetic".into()),
            },
            ModelInfo {
                id: "syn:large:text".into(),
                context_length: None,
                always_on: None,
                provider: Some("synthetic".into()),
            },
        ]);
        provider.set_answer(["ok"]);
        provider
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_models(&self, models: Vec<ModelInfo>) {
        self.lock().models = models;
    }

    pub fn set_answer<I, S>(&self, chunks: I)
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.lock().answer_chunks = chunks.into_iter().map(Into::into).collect();
    }

    /// Script one round in which the model asks for `tools` instead of
    /// answering. Call once per round; rounds are consumed in order.
    pub fn script_tool_round(&self, tools: Vec<(&str, serde_json::Value)>) {
        let round = tools
            .into_iter()
            .enumerate()
            .map(|(index, (name, arguments))| ToolCall {
                id: format!("call_{name}_{index}"),
                name: name.to_string(),
                arguments: arguments.to_string(),
            })
            .collect();
        self.lock().scripted_tool_rounds.push_back(round);
    }

    /// Script a single tool call the model makes before answering.
    pub fn script_tool_call(&self, name: &str, arguments: serde_json::Value) {
        self.script_tool_round(vec![(name, arguments)]);
    }

    /// Make every subsequent call fail with `error`.
    pub fn fail_with(&self, error: AppError) {
        self.lock().failure = Some(error);
    }

    pub fn clear_failure(&self) {
        self.lock().failure = None;
    }

    pub fn calls(&self) -> Vec<RecordedCall> {
        self.lock().calls.clone()
    }

    pub fn call_count(&self) -> usize {
        self.lock().calls.len()
    }

    fn record(&self, call: RecordedCall) -> AppResult<()> {
        let mut state = self.lock();
        state.calls.push(call);
        match &state.failure {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }
}

impl AiProvider for FakeProvider {
    fn list_models(
        &self,
        credentials: &ProviderCredentials,
        cancel: &CancelToken,
    ) -> AppResult<Vec<ModelInfo>> {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        self.record(RecordedCall {
            base_url: credentials.base_url.clone(),
            api_key: credentials.api_key.expose().to_string(),
            model: None,
            streamed: false,
            messages: Vec::new(),
            declared_tools: Vec::new(),
        })?;
        Ok(self.lock().models.clone())
    }

    fn chat(
        &self,
        credentials: &ProviderCredentials,
        request: &ChatRequest,
        sink: &dyn ChatSink,
        cancel: &CancelToken,
    ) -> AppResult<ChatCompletion> {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        self.record(RecordedCall {
            base_url: credentials.base_url.clone(),
            api_key: credentials.api_key.expose().to_string(),
            model: Some(request.model.clone()),
            streamed: request.stream,
            messages: request.messages.clone(),
            declared_tools: request
                .tools
                .iter()
                .filter_map(|spec| {
                    spec.get("function")
                        .and_then(|f| f.get("name"))
                        .and_then(|n| n.as_str())
                        .map(str::to_string)
                })
                .collect(),
        })?;

        if let Some(tool_calls) = self.lock().scripted_tool_rounds.pop_front() {
            return Ok(ChatCompletion {
                content: String::new(),
                finish_reason: Some("tool_calls".into()),
                model: Some(request.model.clone()),
                usage: None,
                tool_calls,
            });
        }

        let chunks = self.lock().answer_chunks.clone();
        let mut content = String::new();
        for chunk in chunks {
            if cancel.is_cancelled() {
                return Err(cancelled_error());
            }
            content.push_str(&chunk);
            sink.delta(&chunk);
        }
        Ok(ChatCompletion {
            content,
            finish_reason: Some("stop".into()),
            model: Some(request.model.clone()),
            usage: None,
            tool_calls: Vec::new(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::ai::provider::{ChatMessage, DiscardSink, SecretString};

    fn credentials() -> ProviderCredentials {
        ProviderCredentials {
            base_url: "https://provider.test/v1".into(),
            api_key: SecretString::new("syn_fake"),
        }
    }

    #[derive(Default)]
    struct Collect(Mutex<String>);

    impl ChatSink for Arc<Collect> {
        fn delta(&self, text: &str) {
            self.0.lock().unwrap().push_str(text);
        }
    }

    #[test]
    fn records_calls_and_streams_scripted_chunks() {
        let provider = FakeProvider::with_defaults();
        provider.set_answer(["Hel", "lo"]);
        let sink = Arc::new(Collect::default());
        let request = ChatRequest::new("syn:large:text", vec![ChatMessage::user("hi")]).streaming();
        let completion = provider
            .chat(&credentials(), &request, &sink, &CancelToken::new())
            .unwrap();
        assert_eq!(completion.content, "Hello");
        assert_eq!(*sink.0.lock().unwrap(), "Hello");
        let calls = provider.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].api_key, "syn_fake");
        assert_eq!(calls[0].model.as_deref(), Some("syn:large:text"));
        assert!(calls[0].streamed);
    }

    #[test]
    fn scripted_failures_apply_to_every_call() {
        let provider = FakeProvider::with_defaults();
        provider.fail_with(AppError::new(
            crate::error::ErrorCategory::Ai,
            "AI_UNAUTHORIZED",
            "nope",
        ));
        let err = provider
            .list_models(&credentials(), &CancelToken::new())
            .unwrap_err();
        assert_eq!(err.code, "AI_UNAUTHORIZED");
        provider.clear_failure();
        assert_eq!(
            provider
                .list_models(&credentials(), &CancelToken::new())
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn cancellation_is_honoured_before_any_work() {
        let provider = FakeProvider::with_defaults();
        let cancel = CancelToken::new();
        cancel.cancel();
        let err = provider.list_models(&credentials(), &cancel).unwrap_err();
        assert_eq!(err.code, "AI_CANCELLED");
        assert_eq!(provider.call_count(), 0);
        let request = ChatRequest::new("m", vec![ChatMessage::user("hi")]);
        assert_eq!(
            provider
                .chat(&credentials(), &request, &DiscardSink, &cancel)
                .unwrap_err()
                .code,
            "AI_CANCELLED"
        );
    }
}
