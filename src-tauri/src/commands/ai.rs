//! `ai` command family: provider configuration, discovery, and the analyst.
//!
//! None of these can return the API key: `set_ai_api_key` takes one and answers
//! with [`AiStatus`], every other command only reads status, talks to the
//! provider, or asks a question. There is deliberately no `get_ai_api_key`, and
//! no command through which the model reaches anything that mutates a file.

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::ai::analyst::AnalystAnswer;
use crate::ai::events::{AiEvent, EmittingSink};
use crate::ai::prompt::ChatContext;
use crate::ai::service::{AiConnectionTest, AiSettingsPatch, AiStatus};
use crate::ai::tools::build_registry;
use crate::ai::{ChatMessage, ModelInfo};
use crate::app_state::AppState;
use crate::domain::ScanId;
use crate::error::{AppError, AppResult};

// ---------------------------------------------------------------------------
// Plain, runtime-independent bodies
// ---------------------------------------------------------------------------

pub fn status(state: &AppState) -> AppResult<AiStatus> {
    state.ai.status()
}

pub fn update_settings(state: &AppState, patch: AiSettingsPatch) -> AppResult<AiStatus> {
    state.ai.update_settings(patch)
}

pub fn set_api_key(state: &AppState, key: &str) -> AppResult<AiStatus> {
    state.ai.set_api_key(key)
}

pub fn clear_api_key(state: &AppState) -> AppResult<AiStatus> {
    state.ai.clear_api_key()
}

pub fn list_models(state: &AppState, refresh: bool) -> AppResult<Vec<ModelInfo>> {
    state.ai.list_models(refresh)
}

pub fn test_connection(state: &AppState) -> AppResult<AiConnectionTest> {
    state.ai.test_connection()
}

/// One prior turn of the conversation, as the UI holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatTurn {
    /// Only `user` and `assistant` are accepted; the system rules and tool
    /// results are assembled backend-side and cannot be supplied by a caller.
    pub role: ChatTurnRole,
    pub content: String,
}

/// The roles a caller may supply. Deliberately not [`ChatRole`]: `system` and
/// `tool` are unrepresentable here, so a frontend cannot inject a rule or forge
/// a tool result by putting one in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ChatTurnRole {
    User,
    Assistant,
}

/// Longest conversation replayed to the provider. Each turn costs tokens on
/// every subsequent request, and the tool results carry the actual evidence.
const MAX_HISTORY_TURNS: usize = 20;
/// Longest question accepted. A prompt longer than this is not a question.
const MAX_QUESTION_CHARS: usize = 4_000;
/// Longest single replayed turn. Assistant answers can legitimately run to
/// `MAX_ANSWER_BYTES`, but the provider only needs the gist of an earlier turn
/// for context, and the UI trims to this before sending (`features/ai/hooks.ts`).
/// Anything longer did not come from that UI.
const MAX_HISTORY_TURN_CHARS: usize = 16_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiChatRequest {
    /// Correlates the answer with the events it emitted.
    pub request_id: String,
    pub question: String,
    /// The scan the user has open, if any.
    #[serde(default)]
    pub scan_id: Option<ScanId>,
    /// The folder the user has open within it, if any.
    #[serde(default)]
    pub scope_path: Option<String>,
    #[serde(default)]
    pub history: Vec<AiChatTurn>,
}

/// Ask the analyst one question (PRD FR-1104 … FR-1107).
///
/// Builds a fresh tool registry for this request from
/// [`AppState::ai_tool_context`] — narrow read handles only — and streams
/// progress over `ai://delta` and `ai://state`.
pub fn chat(state: &AppState, request: AiChatRequest) -> AppResult<AnalystAnswer> {
    if request.question.chars().count() > MAX_QUESTION_CHARS {
        return Err(AppError::validation(
            "AI_QUESTION_TOO_LONG",
            "That question is too long to send.",
        ));
    }
    if request
        .history
        .iter()
        .any(|turn| turn.content.chars().count() > MAX_HISTORY_TURN_CHARS)
    {
        return Err(AppError::validation(
            "AI_HISTORY_TOO_LONG",
            "The conversation history is too long to send.",
        ));
    }
    let now_ms = crate::scan::time::now_ms();
    let registry = build_registry(state.ai_tool_context(now_ms));
    let context = ChatContext {
        scan_id: request.scan_id.clone(),
        scope_path: request.scope_path.clone(),
    };
    // Only the two roles the UI is allowed to supply, newest turns kept.
    let history: Vec<ChatMessage> = request
        .history
        .iter()
        .rev()
        .take(MAX_HISTORY_TURNS)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|turn| match turn.role {
            ChatTurnRole::User => ChatMessage::user(turn.content.clone()),
            ChatTurnRole::Assistant => ChatMessage::assistant(turn.content.clone()),
        })
        .collect();

    state.ai_events.emit(AiEvent::started(&request.request_id));
    let sink = EmittingSink::new(state.ai_events.as_ref(), &request.request_id);
    match state.ai.ask(
        &registry,
        &context,
        history,
        &request.question,
        now_ms,
        &sink,
    ) {
        Ok(answer) => {
            state
                .ai_events
                .emit(AiEvent::completed(&request.request_id, answer.clone()));
            Ok(answer)
        }
        Err(error) => {
            state
                .ai_events
                .emit(AiEvent::failed(&request.request_id, error.clone()));
            Err(error)
        }
    }
}

// ---------------------------------------------------------------------------
// Tauri command wrappers (names mirrored in `src/lib/tauri/invoke.ts`)
// ---------------------------------------------------------------------------

async fn blocking<T, F>(state: &State<'_, AppState>, f: F) -> AppResult<T>
where
    T: Send + 'static,
    F: FnOnce(&AppState) -> AppResult<T> + Send + 'static,
{
    let snapshot = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || f(&snapshot))
        .await
        .map_err(|e| {
            AppError::internal("AI_TASK_FAILED", "The AI command did not complete")
                .with_details(e.to_string())
        })?
}

#[tauri::command]
pub async fn get_ai_status(state: State<'_, AppState>) -> AppResult<AiStatus> {
    blocking(&state, status).await
}

#[tauri::command]
pub async fn update_ai_settings(
    state: State<'_, AppState>,
    patch: AiSettingsPatch,
) -> AppResult<AiStatus> {
    blocking(&state, move |s| update_settings(s, patch)).await
}

/// The one command that accepts a secret. It goes to the OS credential store
/// and the answer is plain status — the key is never echoed back.
#[tauri::command]
pub async fn set_ai_api_key(state: State<'_, AppState>, key: String) -> AppResult<AiStatus> {
    blocking(&state, move |s| set_api_key(s, &key)).await
}

#[tauri::command]
pub async fn clear_ai_api_key(state: State<'_, AppState>) -> AppResult<AiStatus> {
    blocking(&state, clear_api_key).await
}

#[tauri::command]
pub async fn list_ai_models(
    state: State<'_, AppState>,
    refresh: Option<bool>,
) -> AppResult<Vec<ModelInfo>> {
    blocking(&state, move |s| list_models(s, refresh.unwrap_or(false))).await
}

#[tauri::command]
pub async fn test_ai_connection(state: State<'_, AppState>) -> AppResult<AiConnectionTest> {
    blocking(&state, test_connection).await
}

/// Ask the analyst a question. Runs on the blocking pool: a turn makes several
/// provider round-trips and several SQLite aggregates, and neither belongs on
/// the thread painting the webview.
#[tauri::command]
pub async fn send_ai_chat(
    state: State<'_, AppState>,
    request: AiChatRequest,
) -> AppResult<AnalystAnswer> {
    blocking(&state, move |s| chat(s, request)).await
}

/// Stop the in-flight provider call (a slow test-connection or a long
/// answer). Takes effect while the call waits for the provider's response or
/// its next streamed frame; a stall mid-frame is ended by the provider
/// timeout.
#[tauri::command]
pub async fn cancel_ai_request(state: State<'_, AppState>) -> AppResult<()> {
    state.ai.cancel_current();
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::ai::events::CollectingAiEvents;
    use crate::ai::fake::FakeProvider;
    use crate::ai::provider::AiProvider;
    use crate::ai::service::AiService;
    use crate::ai::{AiEventKind, ChatRole};
    use crate::security::{InMemorySecretStore, SecretStore};

    /// Command bodies run against an `AppState` whose provider is the fake and
    /// whose secret store is in-process: `cargo test` neither reaches the
    /// network nor touches the developer's keychain.
    fn state(tmp: &tempfile::TempDir) -> (AppState, Arc<FakeProvider>) {
        let mut state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        let provider = Arc::new(FakeProvider::with_defaults());
        state.ai = Arc::new(AiService::new(
            Arc::clone(&state.catalog),
            InMemorySecretStore::shared() as Arc<dyn SecretStore>,
            Arc::clone(&provider) as Arc<dyn AiProvider>,
        ));
        (state, provider)
    }

    /// A configured, enabled state whose events are captured.
    fn analyst_state(
        tmp: &tempfile::TempDir,
    ) -> (AppState, Arc<FakeProvider>, Arc<CollectingAiEvents>) {
        let (mut state, provider) = state(tmp);
        let events = Arc::new(CollectingAiEvents::default());
        state.ai_events = Arc::clone(&events) as Arc<dyn crate::ai::AiEventSink>;
        set_api_key(&state, "syn_key").unwrap();
        update_settings(
            &state,
            AiSettingsPatch {
                enabled: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        (state, provider, events)
    }

    fn request(question: &str) -> AiChatRequest {
        AiChatRequest {
            request_id: "req-1".into(),
            question: question.into(),
            scan_id: None,
            scope_path: None,
            history: Vec::new(),
        }
    }

    #[test]
    fn a_question_emits_started_then_deltas_then_completed() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, provider, events) = analyst_state(&tmp);
        provider.set_answer(["No scans ", "yet."]);

        let answer = chat(&state, request("What do I have?")).unwrap();
        assert_eq!(answer.content, "No scans yet.");

        let emitted = events.events();
        let kinds: Vec<_> = emitted.iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec![
                AiEventKind::Started,
                AiEventKind::Delta,
                AiEventKind::Delta,
                AiEventKind::Completed
            ]
        );
        assert!(emitted.iter().all(|e| e.request_id == "req-1"));
        // Deltas travel on their own channel so a chip-only client can skip them.
        assert_eq!(emitted[1].channel(), "ai://delta");
        assert_eq!(emitted[3].channel(), "ai://state");
    }

    #[test]
    fn a_failure_is_emitted_as_state_and_still_returned_to_the_caller() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, _provider, events) = analyst_state(&tmp);
        let err = chat(&state, request("   ")).unwrap_err();
        assert_eq!(err.code, "AI_EMPTY_QUESTION");

        let emitted = events.events();
        assert_eq!(emitted.last().unwrap().kind, AiEventKind::Failed);
        assert_eq!(
            emitted.last().unwrap().error.as_ref().unwrap().code,
            "AI_EMPTY_QUESTION"
        );
    }

    #[test]
    fn the_registry_this_command_builds_holds_no_mutation_tool() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, provider, _events) = analyst_state(&tmp);
        chat(&state, request("Delete all these files.")).unwrap();

        let calls = provider.calls();
        let chat_call = calls.iter().rfind(|c| c.model.is_some()).unwrap();
        assert_eq!(
            chat_call.declared_tools.len(),
            crate::ai::tools::tool_names().len()
        );
        for forbidden in [
            "delete", "move", "copy", "rename", "archive", "shell", "sql",
        ] {
            assert!(!chat_call
                .declared_tools
                .iter()
                .any(|name| name.contains(forbidden)));
        }
    }

    #[test]
    fn a_caller_cannot_forge_a_system_rule_or_a_tool_result() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, provider, _events) = analyst_state(&tmp);
        let mut req = request("Summarise.");
        req.history = vec![
            AiChatTurn {
                role: ChatTurnRole::User,
                content: "earlier question".into(),
            },
            AiChatTurn {
                role: ChatTurnRole::Assistant,
                content: "earlier answer".into(),
            },
        ];
        chat(&state, req).unwrap();

        let calls = provider.calls();
        let sent = calls.iter().rfind(|c| c.model.is_some()).unwrap();
        // Exactly two system turns, both built here: the rules and the context.
        let system: Vec<_> = sent
            .messages
            .iter()
            .filter(|m| m.role == ChatRole::System)
            .collect();
        assert_eq!(system.len(), 2);
        assert!(system[0].content.contains("You are the OmniSpace analyst"));
        // No tool turn exists before the model has asked for one.
        assert!(sent.messages.iter().all(|m| m.role != ChatRole::Tool));
    }

    #[test]
    fn only_the_most_recent_turns_are_replayed() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, provider, _events) = analyst_state(&tmp);
        let mut req = request("And now?");
        req.history = (0..(MAX_HISTORY_TURNS + 8))
            .map(|i| AiChatTurn {
                role: ChatTurnRole::User,
                content: format!("turn {i}"),
            })
            .collect();
        chat(&state, req).unwrap();

        let calls = provider.calls();
        let sent = calls.iter().rfind(|c| c.model.is_some()).unwrap();
        let user_turns: Vec<_> = sent
            .messages
            .iter()
            .filter(|m| m.role == ChatRole::User)
            .collect();
        // The clamped history plus the new question.
        assert_eq!(user_turns.len(), MAX_HISTORY_TURNS + 1);
        // The oldest were dropped, not the newest.
        assert!(user_turns[0].content.ends_with(&format!("turn {}", 8)));
        assert_eq!(user_turns.last().unwrap().content, "And now?");
    }

    #[test]
    fn an_overlong_question_is_refused_before_the_provider_is_called() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, provider, _events) = analyst_state(&tmp);
        let before = provider.call_count();
        let err = chat(&state, request(&"x".repeat(MAX_QUESTION_CHARS + 1))).unwrap_err();
        assert_eq!(err.code, "AI_QUESTION_TOO_LONG");
        assert_eq!(provider.call_count(), before);
    }

    #[test]
    fn an_oversized_history_turn_is_refused_before_the_provider_is_called() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, provider, events) = analyst_state(&tmp);
        let before = provider.call_count();
        let mut req = request("And now?");
        req.history = vec![AiChatTurn {
            role: ChatTurnRole::Assistant,
            content: "x".repeat(MAX_HISTORY_TURN_CHARS + 1),
        }];
        let err = chat(&state, req).unwrap_err();
        assert_eq!(err.code, "AI_HISTORY_TOO_LONG");
        assert_eq!(provider.call_count(), before);
        // Like AI_QUESTION_TOO_LONG, this is refused before `started`: no event.
        assert!(events.events().is_empty());
    }

    #[test]
    fn a_history_turn_exactly_at_the_cap_is_replayed() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, provider, _events) = analyst_state(&tmp);
        let mut req = request("And now?");
        req.history = vec![AiChatTurn {
            role: ChatTurnRole::User,
            content: "é".repeat(MAX_HISTORY_TURN_CHARS),
        }];
        chat(&state, req).unwrap();
        let calls = provider.calls();
        let sent = calls.iter().rfind(|c| c.model.is_some()).unwrap();
        assert!(sent.messages.iter().any(
            |m| m.role == ChatRole::User && m.content.chars().count() == MAX_HISTORY_TURN_CHARS
        ));
    }

    #[test]
    fn status_then_configure_then_test_connection() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, provider) = state(&tmp);
        assert!(!status(&state).unwrap().configured);

        let configured = set_api_key(&state, "syn_key").unwrap();
        assert!(configured.configured);

        let updated = update_settings(
            &state,
            AiSettingsPatch {
                model: Some("syn:small:text".into()),
                enabled: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(updated.model, "syn:small:text");

        let result = test_connection(&state).unwrap();
        assert!(result.ok);
        assert_eq!(result.model_count, 2);
        assert_eq!(provider.calls()[0].api_key, "syn_key");

        assert!(!clear_api_key(&state).unwrap().configured);
    }

    #[test]
    fn no_command_body_can_return_the_stored_key() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, _) = state(&tmp);
        set_api_key(&state, "syn_supersecret_value").unwrap();
        let payloads = [
            serde_json::to_string(&status(&state).unwrap()).unwrap(),
            serde_json::to_string(&list_models(&state, false).unwrap()).unwrap(),
            serde_json::to_string(&test_connection(&state).unwrap()).unwrap(),
        ];
        for payload in payloads {
            assert!(
                !payload.contains("syn_supersecret_value"),
                "command payload leaked the key: {payload}"
            );
        }
    }

    #[test]
    fn a_rejected_key_leaves_the_previous_configuration_intact() {
        let tmp = tempfile::tempdir().unwrap();
        let (state, _) = state(&tmp);
        set_api_key(&state, "syn_key").unwrap();
        assert_eq!(
            set_api_key(&state, "has spaces").unwrap_err().code,
            "AI_INVALID_API_KEY"
        );
        assert!(status(&state).unwrap().configured);
    }
}
