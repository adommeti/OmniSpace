//! Synthetic (OpenAI-compatible) provider client.
//!
//! Endpoints, from the current Synthetic API reference:
//!
//! * `GET  {base}/models` — discovery. Returns `{"data":[{"id":…}]}` with
//!   Synthetic extras (`context_length`, `always_on`, `provider`).
//! * `POST {base}/chat/completions` — chat, optionally `stream: true`, which
//!   answers with `data: {…}` SSE frames terminated by `data: [DONE]`.
//!
//! Auth is `Authorization: Bearer <key>`. The key exists only inside this
//! module's request builders: it is never logged, never put in an `AppError`,
//! and never sent as message content.

use std::io::{BufRead, BufReader, Read};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use crate::error::{AppError, AppResult, ErrorCategory};

use super::provider::{
    ai_error, cancelled_error, error_for_status, AiProvider, CancelToken, ChatCompletion,
    ChatRequest, ChatSink, ChatUsage, ModelInfo, ProviderCredentials, ToolCall,
};

/// Connect phase only. A wrong/blackholed base URL should fail fast.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Whole-request budget for discovery and non-streamed chat.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// Whole-request budget for a streamed chat. Longer because the response is
/// produced token by token; cancellation stops a stream between frames, and
/// this is what ends a stream that stalls mid-frame.
const STREAM_TIMEOUT: Duration = Duration::from_secs(300);
/// Cap on bytes read from an error body before it is parsed for a message.
const MAX_ERROR_BODY: u64 = 64 * 1024;
/// Cap on discovery/non-streamed-chat response bodies. `base_url` is a
/// user-editable setting, so a hostile or misbehaving host answering these
/// requests must not be able to grow the process without bound the way
/// `reqwest::blocking::Response::json()` would allow (it buffers the whole
/// body regardless of size).
const MAX_RESPONSE_BODY: u64 = 8 * 1024 * 1024;
/// Cap on assembled answer text. A hostile or malfunctioning provider must not
/// be able to grow this process without bound.
const MAX_ANSWER_BYTES: usize = 1024 * 1024;
/// Highest `index` a streamed tool-call fragment can claim. The index comes
/// from the provider and sizes a `Vec`, so it is clamped rather than trusted.
const MAX_STREAMED_TOOL_CALLS: usize = 32;
/// Cap on one tool call's accumulated argument text.
const MAX_TOOL_ARGUMENT_BYTES: usize = 64 * 1024;
/// How often a cancelled flag is noticed while the request thread is blocked
/// in `send()`.
const CANCEL_POLL: Duration = Duration::from_millis(50);
/// Cap on one SSE line before it is parsed. `read_line` has no ceiling of its
/// own, and every other streamed-path cap applies only after a whole line has
/// been buffered — so without this a 200 body with no newline grows the
/// process until EOF or `STREAM_TIMEOUT`. One frame carries at most one answer
/// delta or one tool-argument fragment, so 256 KiB is far above any real frame
/// and well under `MAX_ANSWER_BYTES`.
const MAX_STREAM_LINE_BYTES: usize = 256 * 1024;

pub struct SyntheticProvider {
    client: reqwest::blocking::Client,
}

impl SyntheticProvider {
    pub fn new() -> AppResult<Self> {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            // No client-wide timeout: each call sets its own, because a stream
            // legitimately outlives a discovery call.
            .timeout(None)
            .user_agent(concat!("OmniSpace/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|err| {
                ai_error("AI_CLIENT_INIT_FAILED", "The HTTP client could not start.")
                    .with_details(transport_detail(err))
            })?;
        Ok(Self { client })
    }

    fn endpoint(credentials: &ProviderCredentials, path: &str) -> String {
        format!("{}/{}", credentials.base_url.trim_end_matches('/'), path)
    }
}

impl AiProvider for SyntheticProvider {
    fn list_models(
        &self,
        credentials: &ProviderCredentials,
        cancel: &CancelToken,
    ) -> AppResult<Vec<ModelInfo>> {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        let response = send_cancellable(
            self.client
                .get(Self::endpoint(credentials, "models"))
                .bearer_auth(credentials.api_key.expose())
                .timeout(REQUEST_TIMEOUT),
            cancel,
        )?;
        let response = check_status(response)?;
        let body: ModelsResponse = read_json_body(
            response,
            "AI_RESPONSE_TOO_LARGE",
            "The provider's model list exceeded the size this build accepts.",
            "AI_BAD_RESPONSE",
            "The provider's model list could not be read.",
        )?;
        let mut models: Vec<ModelInfo> = body
            .data
            .into_iter()
            .filter(|m| !m.id.trim().is_empty())
            .map(|m| ModelInfo {
                id: m.id,
                context_length: m.context_length,
                always_on: m.always_on,
                provider: m.provider,
            })
            .collect();
        models.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(models)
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
        let mut body = json!({
            "model": request.model,
            "messages": request
                .messages
                .iter()
                .map(wire_message)
                .collect::<Vec<_>>(),
            "stream": request.stream,
        });
        if !request.tools.is_empty() {
            body["tools"] = json!(request.tools);
            // "auto" rather than "required": some questions are answered from
            // the conversation alone, and forcing a call would invent one.
            body["tool_choice"] = json!("auto");
        }
        if let Some(temperature) = request.temperature {
            body["temperature"] = json!(temperature);
        }
        if let Some(max_tokens) = request.max_tokens {
            body["max_tokens"] = json!(max_tokens);
        }
        let timeout = if request.stream {
            STREAM_TIMEOUT
        } else {
            REQUEST_TIMEOUT
        };
        let response = send_cancellable(
            self.client
                .post(Self::endpoint(credentials, "chat/completions"))
                .bearer_auth(credentials.api_key.expose())
                .timeout(timeout)
                .json(&body),
            cancel,
        )?;
        let response = check_status(response)?;
        if request.stream {
            read_stream(response, sink, cancel)
        } else {
            let body: ChatResponse = read_json_body(
                response,
                "AI_RESPONSE_TOO_LARGE",
                "The provider's answer exceeded the size this build accepts.",
                "AI_BAD_RESPONSE",
                "The provider's answer could not be read.",
            )?;
            let choice =
                body.choices.into_iter().next().ok_or_else(|| {
                    ai_error("AI_BAD_RESPONSE", "The provider returned no answer.")
                })?;
            let message = choice.message.unwrap_or_default();
            let content = message.content;
            sink.delta(&content);
            Ok(ChatCompletion {
                content,
                finish_reason: choice.finish_reason,
                model: body.model,
                usage: body.usage.map(Into::into),
                tool_calls: message
                    .tool_calls
                    .into_iter()
                    .filter_map(WireToolCall::into_tool_call)
                    .collect(),
            })
        }
    }
}

/// One message in the shape the provider expects. Assistant tool requests and
/// tool results have their own wire forms; everything else is role + content.
fn wire_message(message: &super::provider::ChatMessage) -> serde_json::Value {
    let mut wire = json!({ "role": message.role, "content": message.content });
    if !message.tool_calls.is_empty() {
        wire["tool_calls"] = json!(message
            .tool_calls
            .iter()
            .map(|call| json!({
                "id": call.id,
                "type": "function",
                "function": { "name": call.name, "arguments": call.arguments },
            }))
            .collect::<Vec<_>>());
    }
    if let Some(id) = &message.tool_call_id {
        wire["tool_call_id"] = json!(id);
    }
    wire
}

/// `reqwest::blocking::RequestBuilder::send` has no abort handle: once it is
/// waiting on response headers only its timeout ends it. Running it on its own
/// thread and polling `cancel` here is what lets Stop / a cancelled
/// test-connection return at once instead of after `CONNECT_TIMEOUT` +
/// `REQUEST_TIMEOUT`. One thread per provider call, and provider calls are
/// serialised by the UI, so this is bounded. An abandoned thread finishes on
/// its own when the request times out; its `Response` is then dropped, which
/// closes the connection.
fn send_cancellable(
    builder: reqwest::blocking::RequestBuilder,
    cancel: &CancelToken,
) -> AppResult<reqwest::blocking::Response> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("ai-provider-send".into())
        .spawn(move || {
            let _ = tx.send(builder.send());
        })
        .map_err(|err| {
            ai_error("AI_CLIENT_INIT_FAILED", "The HTTP client could not start.")
                .with_details(super::provider::sanitize_provider_detail(&err.to_string()))
        })?;
    loop {
        match rx.recv_timeout(CANCEL_POLL) {
            Ok(result) => return result.map_err(transport_error),
            Err(RecvTimeoutError::Timeout) => {
                if cancel.is_cancelled() {
                    return Err(cancelled_error());
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(AppError::new(
                    ErrorCategory::Network,
                    "AI_NETWORK_FAILED",
                    "The request to the provider failed.",
                )
                .retryable(true));
            }
        }
    }
}

/// Read `data:`-framed SSE chunks, forwarding each delta and assembling the
/// full answer. Cancellation is checked once per frame, so a cancelled stream
/// stops at the next chunk instead of at the end of the completion; a body
/// that stalls between two frames is only ended by `STREAM_TIMEOUT` —
/// `read_until` has no abort handle.
///
/// Every buffer this function grows is bounded: one line is capped at
/// [`MAX_STREAM_LINE_BYTES`] (256 KiB), the assembled answer at
/// [`MAX_ANSWER_BYTES`] (1 MiB), and pending tool-call arguments at
/// `(MAX_STREAMED_TOOL_CALLS + 1) * MAX_TOOL_ARGUMENT_BYTES` (~2 MiB). Total
/// bytes on the wire are otherwise bounded only by `STREAM_TIMEOUT` — a
/// whole-stream cap is deliberately not added, since a 1 MiB answer streamed
/// token by token is tens of MiB of SSE framing and would be truncated by one.
fn read_stream(
    response: reqwest::blocking::Response,
    sink: &dyn ChatSink,
    cancel: &CancelToken,
) -> AppResult<ChatCompletion> {
    let mut reader = BufReader::new(response);
    let mut line: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut finish_reason = None;
    let mut model = None;
    let mut usage = None;
    // Tool calls arrive spread across frames: an `index` identifies which call
    // a fragment belongs to, and `function.arguments` is concatenated.
    let mut pending: Vec<PartialToolCall> = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err(cancelled_error());
        }
        line.clear();
        // `Take` bounds one line at MAX_STREAM_LINE_BYTES + 1: reading one byte
        // past the cap without hitting a newline is how a hostile, newline-free
        // body is told apart from a line that legitimately ends right at the
        // cap. `read_until` (unlike `read_line`) does not UTF-8-validate as it
        // goes, so a limit that lands mid-codepoint cannot be misreported as a
        // stream failure instead of the size error below.
        let read = reader
            .by_ref()
            .take(MAX_STREAM_LINE_BYTES as u64 + 1)
            .read_until(b'\n', &mut line)
            .map_err(|err| {
                ai_error("AI_STREAM_FAILED", "The provider's response stopped early.")
                    .with_details(super::provider::sanitize_provider_detail(&err.to_string()))
                    .retryable(true)
            })?;
        if read == 0 {
            break;
        }
        // `Take` stopped us one byte past the cap without seeing a newline:
        // this line would keep growing, so refuse it before it is parsed.
        if line.len() > MAX_STREAM_LINE_BYTES && !line.ends_with(b"\n") {
            return Err(ai_error(
                "AI_RESPONSE_TOO_LARGE",
                "The provider's answer exceeded the size this build accepts.",
            ));
        }
        let text = std::str::from_utf8(&line).map_err(|err| {
            ai_error("AI_STREAM_FAILED", "The provider's response stopped early.")
                .with_details(super::provider::sanitize_provider_detail(&err.to_string()))
                .retryable(true)
        })?;
        let Some(payload) = text.trim_end().strip_prefix("data:") else {
            continue; // comments, `event:` lines and blank separators
        };
        let payload = payload.trim();
        if payload == "[DONE]" {
            break;
        }
        let chunk: StreamChunk = match serde_json::from_str(payload) {
            Ok(chunk) => chunk,
            // A frame this build does not understand is not fatal: the answer
            // so far is still valid and the next frame may be fine.
            Err(_) => continue,
        };
        if chunk.model.is_some() {
            model = chunk.model;
        }
        if let Some(u) = chunk.usage {
            usage = Some(u.into());
        }
        for choice in chunk.choices {
            if let Some(reason) = choice.finish_reason {
                finish_reason = Some(reason);
            }
            let Some(delta) = choice.delta else {
                continue;
            };
            for fragment in delta.tool_calls {
                let slot = fragment.index.unwrap_or(0).min(MAX_STREAMED_TOOL_CALLS);
                while pending.len() <= slot {
                    pending.push(PartialToolCall::default());
                }
                let target = &mut pending[slot];
                if let Some(id) = fragment.id {
                    target.id = id;
                }
                if let Some(function) = fragment.function {
                    if let Some(name) = function.name {
                        target.name.push_str(&name);
                    }
                    if let Some(arguments) = function.arguments {
                        if target.arguments.len() + arguments.len() > MAX_TOOL_ARGUMENT_BYTES {
                            return Err(ai_error(
                                "AI_RESPONSE_TOO_LARGE",
                                "The provider's tool call exceeded the size this build accepts.",
                            ));
                        }
                        target.arguments.push_str(&arguments);
                    }
                }
            }
            let Some(text) = delta.content else {
                continue;
            };
            if text.is_empty() {
                continue;
            }
            if content.len() + text.len() > MAX_ANSWER_BYTES {
                return Err(ai_error(
                    "AI_RESPONSE_TOO_LARGE",
                    "The provider's answer exceeded the size this build accepts.",
                ));
            }
            content.push_str(&text);
            sink.delta(&text);
        }
    }
    Ok(ChatCompletion {
        content,
        finish_reason,
        model,
        usage,
        tool_calls: pending
            .into_iter()
            .filter(|call| !call.name.is_empty())
            .map(|call| ToolCall {
                id: call.id,
                name: call.name,
                arguments: call.arguments,
            })
            .collect(),
    })
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

/// Reads a JSON body bounded by [`MAX_RESPONSE_BODY`], instead of
/// `Response::json()`, which buffers the whole body regardless of size.
fn read_json_body<T: serde::de::DeserializeOwned>(
    response: reqwest::blocking::Response,
    too_large_code: &str,
    too_large_message: &str,
    bad_code: &str,
    bad_message: &str,
) -> AppResult<T> {
    let mut body = Vec::new();
    let read = response
        .take(MAX_RESPONSE_BODY + 1)
        .read_to_end(&mut body)
        .map_err(|err| {
            ai_error(bad_code, bad_message)
                .with_details(super::provider::sanitize_provider_detail(&err.to_string()))
        })?;
    if read as u64 > MAX_RESPONSE_BODY {
        return Err(ai_error(too_large_code, too_large_message));
    }
    serde_json::from_slice(&body).map_err(|err| {
        ai_error(bad_code, bad_message)
            .with_details(super::provider::sanitize_provider_detail(&err.to_string()))
    })
}

/// Turn a non-2xx response into a typed error, reading a bounded amount of the
/// body to recover the provider's own message.
fn check_status(response: reqwest::blocking::Response) -> AppResult<reqwest::blocking::Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let mut body = String::new();
    let _ = response.take(MAX_ERROR_BODY).read_to_string(&mut body);
    let detail = serde_json::from_str::<ErrorEnvelope>(&body)
        .ok()
        .and_then(|e| e.error.and_then(|e| e.message))
        .or_else(|| {
            let trimmed = body.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
    Err(error_for_status(status.as_u16(), detail.as_deref()))
}

/// Transport failures. `without_url()` first: the URL is the one field of a
/// reqwest error that could carry user-supplied text into a message.
fn transport_error(err: reqwest::Error) -> AppError {
    let timed_out = err.is_timeout();
    let connect_failed = err.is_connect();
    let detail = transport_detail(err);
    if timed_out {
        return ai_error("AI_TIMEOUT", "The provider did not respond in time.")
            .retryable(true)
            .with_details(detail);
    }
    let message = if connect_failed {
        "Could not connect to the provider. Check the base URL and your network."
    } else {
        "The request to the provider failed."
    };
    AppError::new(ErrorCategory::Network, "AI_NETWORK_FAILED", message)
        .retryable(true)
        .with_details(detail)
}

fn transport_detail(err: reqwest::Error) -> String {
    super::provider::sanitize_provider_detail(&err.without_url().to_string())
}

// ---------------------------------------------------------------------------
// Wire types (provider-shaped; unknown fields ignored)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct ModelsResponse {
    #[serde(default)]
    data: Vec<WireModel>,
}

#[derive(Debug, Deserialize)]
struct WireModel {
    id: String,
    #[serde(default)]
    context_length: Option<u64>,
    #[serde(default)]
    always_on: Option<bool>,
    #[serde(default)]
    provider: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChatResponse {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    choices: Vec<WireChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct WireChoice {
    #[serde(default)]
    message: Option<WireMessage>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct WireMessage {
    #[serde(default)]
    content: String,
    #[serde(default)]
    tool_calls: Vec<WireToolCall>,
}

#[derive(Debug, Deserialize)]
struct WireToolCall {
    #[serde(default)]
    id: String,
    #[serde(default)]
    function: Option<WireFunction>,
}

#[derive(Debug, Deserialize)]
struct WireFunction {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

impl WireToolCall {
    /// A fragment with no function name is not a call this build can service.
    fn into_tool_call(self) -> Option<ToolCall> {
        let function = self.function?;
        let name = function.name.filter(|n| !n.is_empty())?;
        Some(ToolCall {
            id: self.id,
            name,
            arguments: function.arguments.unwrap_or_default(),
        })
    }
}

#[derive(Debug, Deserialize)]
struct StreamToolCall {
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<WireFunction>,
}

#[derive(Debug, Deserialize)]
struct StreamChunk {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    usage: Option<WireUsage>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Option<StreamDelta>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    tool_calls: Vec<StreamToolCall>,
}

#[derive(Debug, Deserialize)]
struct WireUsage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

impl From<WireUsage> for ChatUsage {
    fn from(usage: WireUsage) -> Self {
        Self {
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: usage.total_tokens,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error: Option<ErrorBody>,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    #[serde(default)]
    message: Option<String>,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::io::Write;
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::ai::provider::{ChatMessage, DiscardSink, SecretString};

    /// A one-request loopback HTTP server. Local only: `cargo test` never
    /// reaches the network, and the recorded request proves what the client
    /// actually sent (headers included).
    struct StubServer {
        base_url: String,
        requests: mpsc::Receiver<String>,
    }

    fn serve(responses: Vec<String>) -> StubServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let (tx, requests) = mpsc::channel();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let head = read_request_head(&mut stream);
                let _ = tx.send(head);
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        StubServer { base_url, requests }
    }

    /// Reads the request head plus any `Content-Length` body, so the client is
    /// never left writing into a closed socket.
    fn read_request_head(stream: &mut TcpStream) -> String {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut head = String::new();
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap_or(0);
            }
            let done = line == "\r\n" || line == "\n";
            head.push_str(&line);
            if done {
                break;
            }
        }
        if length > 0 {
            let mut body = vec![0u8; length];
            if reader.read_exact(&mut body).is_ok() {
                head.push_str(&String::from_utf8_lossy(&body));
            }
        }
        head
    }

    fn http(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn credentials(base_url: &str) -> ProviderCredentials {
        ProviderCredentials {
            base_url: base_url.to_string(),
            api_key: SecretString::new("syn_test_key"),
        }
    }

    /// Accepts one connection, reads the request, and never answers — the
    /// provider is "up" but silent. Held open until the returned sender is
    /// dropped.
    fn serve_silently() -> (String, mpsc::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let (release, held) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let _ = read_request_head(&mut stream);
            let _ = held.recv(); // blocks until the test drops `release`
        });
        (base_url, release)
    }

    #[derive(Default)]
    struct RecordingSink(Mutex<Vec<String>>);

    impl ChatSink for Arc<RecordingSink> {
        fn delta(&self, text: &str) {
            self.0.lock().unwrap().push(text.to_string());
        }
    }

    #[test]
    fn discovery_parses_synthetic_model_payloads_and_sends_bearer_auth() {
        let server = serve(vec![http(
            "200 OK",
            "application/json",
            r#"{"data":[{"id":"hf:zai-org/GLM-5.2","context_length":524288,"always_on":true,"provider":"synthetic"},
                       {"id":"hf:openai/gpt-oss-120b"},{"id":"  "}]}"#,
        )]);
        let provider = SyntheticProvider::new().unwrap();
        let models = provider
            .list_models(&credentials(&server.base_url), &CancelToken::new())
            .unwrap();
        assert_eq!(models.len(), 2, "blank ids are dropped");
        assert_eq!(models[0].id, "hf:openai/gpt-oss-120b");
        assert_eq!(models[1].context_length, Some(524_288));
        assert_eq!(models[1].always_on, Some(true));

        let request = server.requests.recv().unwrap();
        assert!(request.starts_with("GET /models HTTP/1.1"), "{request}");
        assert!(request.contains("authorization: Bearer syn_test_key"));
    }

    #[test]
    fn non_streamed_chat_returns_the_answer_and_usage() {
        let server = serve(vec![http(
            "200 OK",
            "application/json",
            r#"{"model":"hf:zai-org/GLM-5.2","choices":[{"message":{"role":"assistant","content":"42 GB"},
                "finish_reason":"stop"}],"usage":{"prompt_tokens":16,"completion_tokens":58,"total_tokens":74}}"#,
        )]);
        let provider = SyntheticProvider::new().unwrap();
        let request = ChatRequest::new("syn:large:text", vec![ChatMessage::user("how big?")]);
        let completion = provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &DiscardSink,
                &CancelToken::new(),
            )
            .unwrap();
        assert_eq!(completion.content, "42 GB");
        assert_eq!(completion.finish_reason.as_deref(), Some("stop"));
        assert_eq!(completion.usage.unwrap().total_tokens, 74);

        let sent = server.requests.recv().unwrap();
        assert!(
            sent.starts_with("POST /chat/completions HTTP/1.1"),
            "{sent}"
        );
        assert!(sent.contains(r#""model":"syn:large:text""#));
        assert!(sent.contains(r#""stream":false"#));
    }

    #[test]
    fn streamed_chat_forwards_each_delta_and_assembles_the_answer() {
        let body = concat!(
            "data: {\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            ": keep-alive comment\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: not json at all\n\n",
            "data: [DONE]\n\n",
        );
        let server = serve(vec![http("200 OK", "text/event-stream", body)]);
        let provider = SyntheticProvider::new().unwrap();
        let sink = Arc::new(RecordingSink::default());
        let request = ChatRequest::new("syn:large:text", vec![ChatMessage::user("hi")]).streaming();
        let completion = provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &sink,
                &CancelToken::new(),
            )
            .unwrap();
        assert_eq!(completion.content, "Hello");
        assert_eq!(completion.finish_reason.as_deref(), Some("stop"));
        assert_eq!(completion.model.as_deref(), Some("m"));
        assert_eq!(*sink.0.lock().unwrap(), vec!["Hel", "lo"]);

        let sent = server.requests.recv().unwrap();
        assert!(sent.contains(r#""stream":true"#));
    }

    #[test]
    fn a_cancelled_stream_stops_without_returning_an_answer() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"one\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"two\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        let server = serve(vec![http("200 OK", "text/event-stream", body)]);
        let provider = SyntheticProvider::new().unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let request = ChatRequest::new("syn:large:text", vec![ChatMessage::user("hi")]).streaming();
        let err = provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &DiscardSink,
                &cancel,
            )
            .unwrap_err();
        assert_eq!(err.code, "AI_CANCELLED");
    }

    #[test]
    fn cancelling_while_waiting_for_headers_returns_promptly() {
        let (base_url, _release) = serve_silently();
        let provider = SyntheticProvider::new().unwrap();
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            trigger.cancel();
        });
        let started = std::time::Instant::now();
        let err = provider
            .list_models(&credentials(&base_url), &cancel)
            .unwrap_err();
        assert_eq!(err.code, "AI_CANCELLED");
        // Far below CONNECT_TIMEOUT + REQUEST_TIMEOUT (70 s), which is what a
        // cancel used to wait for.
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn cancelling_a_streamed_chat_before_its_first_byte_returns_promptly() {
        let (base_url, _release) = serve_silently();
        let provider = SyntheticProvider::new().unwrap();
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            trigger.cancel();
        });
        let started = std::time::Instant::now();
        let request = ChatRequest::new("m", vec![ChatMessage::user("hi")]).streaming();
        let err = provider
            .chat(&credentials(&base_url), &request, &DiscardSink, &cancel)
            .unwrap_err();
        assert_eq!(err.code, "AI_CANCELLED");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn declared_tools_are_sent_and_tool_calls_come_back_parsed() {
        let server = serve(vec![http(
            "200 OK",
            "application/json",
            r#"{"choices":[{"message":{"role":"assistant","content":"",
                "tool_calls":[{"id":"call_1","type":"function","function":
                {"name":"owner_breakdown","arguments":"{\"scanId\":\"s1\"}"}}]},
                "finish_reason":"tool_calls"}]}"#,
        )]);
        let provider = SyntheticProvider::new().unwrap();
        let request = ChatRequest::new("syn:large:text", vec![ChatMessage::user("who?")])
            .with_tools(vec![json!({
                "type": "function",
                "function": { "name": "owner_breakdown", "description": "d", "parameters": {} },
            })]);
        let completion = provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &DiscardSink,
                &CancelToken::new(),
            )
            .unwrap();
        assert_eq!(completion.tool_calls.len(), 1);
        assert_eq!(completion.tool_calls[0].name, "owner_breakdown");
        assert_eq!(completion.tool_calls[0].id, "call_1");
        assert_eq!(completion.tool_calls[0].arguments, r#"{"scanId":"s1"}"#);

        let sent = server.requests.recv().unwrap();
        assert!(sent.contains(r#""tools":["#));
        assert!(sent.contains(r#""tool_choice":"auto""#));
    }

    #[test]
    fn a_request_without_tools_sends_no_tools_field_at_all() {
        let server = serve(vec![http(
            "200 OK",
            "application/json",
            r#"{"choices":[{"message":{"content":"hi"}}]}"#,
        )]);
        let provider = SyntheticProvider::new().unwrap();
        let request = ChatRequest::new("m", vec![ChatMessage::user("hi")]);
        provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &DiscardSink,
                &CancelToken::new(),
            )
            .unwrap();
        let sent = server.requests.recv().unwrap();
        assert!(!sent.contains("\"tools\""));
        assert!(!sent.contains("tool_choice"));
    }

    #[test]
    fn streamed_tool_calls_are_reassembled_across_frames() {
        let body = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_9\",",
            "\"function\":{\"name\":\"largest_\",\"arguments\":\"{\\\"scanId\\\"\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,",
            "\"function\":{\"name\":\"files\",\"arguments\":\":\\\"s1\\\"}\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        let server = serve(vec![http("200 OK", "text/event-stream", body)]);
        let provider = SyntheticProvider::new().unwrap();
        let request = ChatRequest::new("m", vec![ChatMessage::user("hi")]).streaming();
        let completion = provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &DiscardSink,
                &CancelToken::new(),
            )
            .unwrap();
        assert_eq!(completion.tool_calls.len(), 1);
        assert_eq!(completion.tool_calls[0].name, "largest_files");
        assert_eq!(completion.tool_calls[0].id, "call_9");
        assert_eq!(completion.tool_calls[0].arguments, r#"{"scanId":"s1"}"#);
        assert_eq!(completion.finish_reason.as_deref(), Some("tool_calls"));
    }

    #[test]
    fn a_wild_tool_call_index_cannot_size_an_allocation() {
        let body = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"tool_calls\":[{{\"index\":{},\
             \"function\":{{\"name\":\"scan_summary\"}}}}]}}}}]}}\n\ndata: [DONE]\n\n",
            u32::MAX
        );
        let server = serve(vec![http("200 OK", "text/event-stream", &body)]);
        let provider = SyntheticProvider::new().unwrap();
        let request = ChatRequest::new("m", vec![ChatMessage::user("hi")]).streaming();
        let completion = provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &DiscardSink,
                &CancelToken::new(),
            )
            .unwrap();
        // Clamped to the ceiling, not honoured as a length.
        assert_eq!(completion.tool_calls.len(), 1);
        assert_eq!(completion.tool_calls[0].name, "scan_summary");
    }

    #[test]
    fn an_endless_sse_line_is_refused_instead_of_buffered() {
        // One `data:` line, no newline, past the per-line cap. Ordinary frames
        // are ~200 bytes; a line this long is not a frame, it is a hostile
        // body.
        let body = format!("data: {}", "x".repeat(MAX_STREAM_LINE_BYTES + 4096));
        let server = serve(vec![http("200 OK", "text/event-stream", &body)]);
        let provider = SyntheticProvider::new().unwrap();
        let request = ChatRequest::new("m", vec![ChatMessage::user("hi")]).streaming();
        let err = provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &DiscardSink,
                &CancelToken::new(),
            )
            .unwrap_err();
        assert_eq!(err.code, "AI_RESPONSE_TOO_LARGE");
    }

    #[test]
    fn a_line_exactly_at_the_cap_is_still_parsed() {
        // prefix `data: {"choices":[{"delta":{"content":"` is 39 bytes,
        // suffix `"}}]}` is 5 bytes.
        let prefix = "data: {\"choices\":[{\"delta\":{\"content\":\"";
        let suffix = "\"}}]}";
        assert_eq!(prefix.len(), 39);
        assert_eq!(suffix.len(), 5);
        let n = MAX_STREAM_LINE_BYTES - prefix.len() - suffix.len();
        let first_line = format!("{prefix}{}{suffix}", "y".repeat(n));
        assert_eq!(first_line.len(), MAX_STREAM_LINE_BYTES);
        let body = format!("{first_line}\n\ndata: [DONE]\n\n");
        let server = serve(vec![http("200 OK", "text/event-stream", &body)]);
        let provider = SyntheticProvider::new().unwrap();
        let request = ChatRequest::new("m", vec![ChatMessage::user("hi")]).streaming();
        let completion = provider
            .chat(
                &credentials(&server.base_url),
                &request,
                &DiscardSink,
                &CancelToken::new(),
            )
            .unwrap();
        assert_eq!(completion.content.len(), n);
    }

    #[test]
    fn tool_results_and_requests_serialise_in_the_shape_the_provider_expects() {
        let assistant = ChatMessage::tool_requests(
            "",
            vec![ToolCall {
                id: "call_1".into(),
                name: "scan_summary".into(),
                arguments: "{}".into(),
            }],
        );
        let wire = wire_message(&assistant);
        assert_eq!(wire["role"], "assistant");
        assert_eq!(wire["tool_calls"][0]["type"], "function");
        assert_eq!(wire["tool_calls"][0]["function"]["name"], "scan_summary");

        let result = ChatMessage::tool_result("call_1", r#"{"ok":true}"#);
        let wire = wire_message(&result);
        assert_eq!(wire["role"], "tool");
        assert_eq!(wire["tool_call_id"], "call_1");
        assert_eq!(wire["content"], r#"{"ok":true}"#);
        assert!(wire.get("tool_calls").is_none());
    }

    #[test]
    fn provider_rejections_map_to_typed_errors_carrying_the_provider_message() {
        let server = serve(vec![http(
            "401 Unauthorized",
            "application/json",
            r#"{"error":{"message":"Invalid API key provided"}}"#,
        )]);
        let provider = SyntheticProvider::new().unwrap();
        let err = provider
            .list_models(&credentials(&server.base_url), &CancelToken::new())
            .unwrap_err();
        assert_eq!(err.code, "AI_UNAUTHORIZED");
        assert!(!err.retryable);
        assert_eq!(err.details.as_deref(), Some("Invalid API key provided"));
        // The key must not travel back out in the error.
        assert!(!format!("{err:?}").contains("syn_test_key"));
    }

    #[test]
    fn rate_limiting_is_reported_as_retryable() {
        let server = serve(vec![http(
            "429 Too Many Requests",
            "text/plain",
            "slow down",
        )]);
        let provider = SyntheticProvider::new().unwrap();
        let err = provider
            .list_models(&credentials(&server.base_url), &CancelToken::new())
            .unwrap_err();
        assert_eq!(err.code, "AI_RATE_LIMITED");
        assert!(err.retryable);
        assert_eq!(err.details.as_deref(), Some("slow down"));
    }

    #[test]
    fn a_malformed_discovery_payload_is_a_bad_response_not_a_panic() {
        let server = serve(vec![http("200 OK", "application/json", "{\"data\": 12}")]);
        let provider = SyntheticProvider::new().unwrap();
        let err = provider
            .list_models(&credentials(&server.base_url), &CancelToken::new())
            .unwrap_err();
        assert_eq!(err.code, "AI_BAD_RESPONSE");
    }

    #[test]
    fn an_unreachable_provider_is_a_retryable_network_error() {
        // Bind, then drop the listener so the port is closed.
        let port = {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let provider = SyntheticProvider::new().unwrap();
        let err = provider
            .list_models(
                &credentials(&format!("http://127.0.0.1:{port}")),
                &CancelToken::new(),
            )
            .unwrap_err();
        assert_eq!(err.code, "AI_NETWORK_FAILED");
        assert!(err.retryable);
    }
}
