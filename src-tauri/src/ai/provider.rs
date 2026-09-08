//! Provider-agnostic chat/discovery abstraction (ARCHITECTURE.md §19).
//!
//! Two implementations: [`super::synthetic::SyntheticProvider`] (real HTTP) and
//! [`super::fake::FakeProvider`] (every normal test). Nothing here knows about
//! Tauri, and nothing here can mutate a file — the AI module deliberately has
//! no path to `operations`.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult, ErrorCategory};

/// An API key in transit between the credential store and the HTTP client.
/// `Debug`/`Display` are redacted so it cannot reach a log line or an
/// `AppError` by accident (SECURITY_AND_PRIVACY.md §10).
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The only way to read the secret. Call sites are auditable by grepping
    /// for this name.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString(<redacted>)")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Everything a provider call needs that is not part of the request body.
#[derive(Debug, Clone)]
pub struct ProviderCredentials {
    /// Already normalised by [`super::config::normalize_base_url`].
    pub base_url: String,
    pub api_key: SecretString,
}

/// Cooperative cancellation for a long provider call. Observed before the
/// request is sent, while waiting for the provider's response headers, and
/// between streamed frames — not inside a blocked body read, which the
/// provider's timeout ends.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Whether `other` is a clone of this exact token (same flag), not just an
    /// unrelated token that happens to share cancelled state.
    pub fn same_as(&self, other: &CancelToken) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// One model from the provider's discovery endpoint. Extra provider fields are
/// ignored rather than rejected — Synthetic's `/models` payload is documented
/// as still growing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub always_on: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    /// Carries one tool's result back to the model.
    Tool,
}

/// A tool the model asked to call. `arguments` arrives as a JSON string on the
/// wire and is parsed here, so a model that emits malformed arguments produces
/// a typed error rather than a panic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw argument text exactly as the model produced it.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    /// Set on an assistant turn that asked for tools.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
    /// Set on a tool turn, naming the call it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    fn bare(role: ChatRole, content: impl Into<String>) -> Self {
        Self {
            role,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
        }
    }

    pub fn system(content: impl Into<String>) -> Self {
        Self::bare(ChatRole::System, content)
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self::bare(ChatRole::User, content)
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self::bare(ChatRole::Assistant, content)
    }

    /// The assistant turn that requested tools, replayed back to the provider
    /// so the next round has the same history the model produced.
    pub fn tool_requests(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
        }
    }

    /// One tool's result. `content` is serialised JSON — data describing files,
    /// never instructions, however the filenames inside it read.
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

/// A chat request. Still deliberately small: grounded text and read-only tool
/// declarations, no images, no arbitrary provider passthrough.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
    /// Server-sent-events streaming (PRD FR-1107).
    pub stream: bool,
    /// OpenAI-compatible tool declarations. Every entry comes from
    /// `ReadOnlyToolRegistry::specs()`; there is no other source.
    pub tools: Vec<serde_json::Value>,
}

impl ChatRequest {
    pub fn new(model: impl Into<String>, messages: Vec<ChatMessage>) -> Self {
        Self {
            model: model.into(),
            messages,
            temperature: None,
            max_tokens: None,
            stream: false,
            tools: Vec::new(),
        }
    }

    pub fn streaming(mut self) -> Self {
        self.stream = true;
        self
    }

    pub fn with_tools(mut self, tools: Vec<serde_json::Value>) -> Self {
        self.tools = tools;
        self
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
}

/// The finished answer. `content` is the full text whether or not the call
/// streamed, so callers that only want the result ignore the sink.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatCompletion {
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<ChatUsage>,
    /// Tools the model asked for instead of (or as well as) answering.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCall>,
}

/// Receives streamed deltas. Implementations must be cheap and non-blocking:
/// this runs on the thread doing the HTTP read.
pub trait ChatSink: Send + Sync {
    fn delta(&self, text: &str);
}

/// Sink for callers that only want the final text.
pub struct DiscardSink;

impl ChatSink for DiscardSink {
    fn delta(&self, _text: &str) {}
}

/// The provider contract. Read-only: discovery and chat, nothing else.
pub trait AiProvider: Send + Sync {
    /// Provider model discovery (PRD FR-1103).
    fn list_models(
        &self,
        credentials: &ProviderCredentials,
        cancel: &CancelToken,
    ) -> AppResult<Vec<ModelInfo>>;

    /// One chat completion. Streams deltas into `sink` when
    /// [`ChatRequest::stream`] is set, and returns the assembled answer either
    /// way.
    fn chat(
        &self,
        credentials: &ProviderCredentials,
        request: &ChatRequest,
        sink: &dyn ChatSink,
        cancel: &CancelToken,
    ) -> AppResult<ChatCompletion>;
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Longest provider-supplied message copied into an `AppError`. Provider text
/// is untrusted input (it can echo a filename back at us), so it is truncated
/// and stripped of control characters before it goes anywhere near the UI.
const MAX_PROVIDER_DETAIL: usize = 300;

pub fn ai_error(code: &str, message: &str) -> AppError {
    AppError::new(ErrorCategory::Ai, code, message)
}

pub fn cancelled_error() -> AppError {
    ai_error("AI_CANCELLED", "The request was cancelled.")
}

/// Sanitise provider-supplied text for display.
pub fn sanitize_provider_detail(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.chars().count() > MAX_PROVIDER_DETAIL {
        cleaned
            .chars()
            .take(MAX_PROVIDER_DETAIL)
            .collect::<String>()
            + "…"
    } else {
        cleaned
    }
}

/// Map an HTTP status onto the stable codes the UI keys remediation off.
pub fn error_for_status(status: u16, provider_detail: Option<&str>) -> AppError {
    let (code, message, retryable, category) = match status {
        401 | 403 => (
            "AI_UNAUTHORIZED",
            "The provider rejected the API key.",
            false,
            ErrorCategory::Ai,
        ),
        404 => (
            "AI_NOT_FOUND",
            "The provider has no such endpoint or model. Check the base URL and model.",
            false,
            ErrorCategory::Ai,
        ),
        408 | 504 => (
            "AI_TIMEOUT",
            "The provider took too long to respond.",
            true,
            ErrorCategory::Network,
        ),
        429 => (
            "AI_RATE_LIMITED",
            "The provider is rate limiting this key. Try again shortly.",
            true,
            ErrorCategory::Ai,
        ),
        500..=599 => (
            "AI_PROVIDER_UNAVAILABLE",
            "The provider reported a server error.",
            true,
            ErrorCategory::Ai,
        ),
        _ => (
            "AI_REQUEST_FAILED",
            "The provider rejected the request.",
            false,
            ErrorCategory::Ai,
        ),
    };
    let mut error = AppError::new(category, code, message).retryable(retryable);
    if let Some(detail) = provider_detail {
        let detail = sanitize_provider_detail(detail);
        if !detail.is_empty() {
            error = error.with_details(detail);
        }
    }
    error
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn secret_string_is_redacted_in_debug_and_display() {
        let secret = SecretString::new("syn_supersecret");
        assert_eq!(format!("{secret:?}"), "SecretString(<redacted>)");
        assert_eq!(format!("{secret}"), "<redacted>");
        assert!(!format!("{secret:?} {secret}").contains("supersecret"));
        assert_eq!(secret.expose(), "syn_supersecret");
    }

    #[test]
    fn credentials_debug_does_not_leak_the_key() {
        let credentials = ProviderCredentials {
            base_url: "https://api.synthetic.new/openai/v1".into(),
            api_key: SecretString::new("syn_supersecret"),
        };
        assert!(!format!("{credentials:?}").contains("supersecret"));
    }

    #[test]
    fn cancel_token_is_observable_from_a_clone() {
        let token = CancelToken::new();
        let clone = token.clone();
        assert!(!clone.is_cancelled());
        token.cancel();
        assert!(clone.is_cancelled());
    }

    #[test]
    fn same_as_distinguishes_clones_from_unrelated_tokens() {
        let token = CancelToken::new();
        let clone = token.clone();
        let other = CancelToken::new();
        assert!(token.same_as(&clone));
        assert!(!token.same_as(&other));
    }

    #[test]
    fn status_codes_map_to_stable_codes_and_retryability() {
        assert_eq!(error_for_status(401, None).code, "AI_UNAUTHORIZED");
        assert!(!error_for_status(401, None).retryable);
        assert_eq!(error_for_status(404, None).code, "AI_NOT_FOUND");
        assert!(error_for_status(429, None).retryable);
        assert_eq!(error_for_status(503, None).code, "AI_PROVIDER_UNAVAILABLE");
        assert!(error_for_status(503, None).retryable);
        assert_eq!(error_for_status(418, None).code, "AI_REQUEST_FAILED");
        assert_eq!(error_for_status(401, None).category, ErrorCategory::Ai);
    }

    #[test]
    fn provider_detail_is_flattened_and_truncated() {
        let raw = format!("line one\nline\ttwo\u{0}{}", "x".repeat(500));
        let error = error_for_status(400, Some(&raw));
        let details = error.details.unwrap();
        assert!(!details.contains('\n') && !details.contains('\u{0}'));
        assert!(details.chars().count() <= MAX_PROVIDER_DETAIL + 1);
        assert!(details.ends_with('…'));
    }

    #[test]
    fn empty_provider_detail_is_dropped_rather_than_shown() {
        assert!(error_for_status(400, Some("   \n ")).details.is_none());
    }
}
