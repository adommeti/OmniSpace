//! `ai` command family: provider configuration and discovery.
//!
//! Six commands, none of which can return the API key: `set_ai_api_key` takes
//! one and answers with [`AiStatus`], every other command only reads status or
//! talks to the provider. There is deliberately no `get_ai_api_key`.

use tauri::State;

use crate::ai::service::{AiConnectionTest, AiSettingsPatch, AiStatus};
use crate::ai::ModelInfo;
use crate::app_state::AppState;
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

/// Stop the in-flight provider call (a slow test-connection, say).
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
    use crate::ai::fake::FakeProvider;
    use crate::ai::provider::AiProvider;
    use crate::ai::service::AiService;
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
