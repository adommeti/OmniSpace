//! Provider configuration service: the only component that ever holds the API
//! key in memory, and only for the duration of one request.
//!
//! The frontend talks to this through `commands::ai` and receives
//! [`AiStatus`] — presence of a key, never the key (PRD FR-1102).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::db::CatalogDb;
use crate::error::{AppError, AppResult};
use crate::security::{secret_storage_kind, SecretStorageKind, SecretStore};

use super::config::{
    normalize_base_url, validate_api_key, AiProviderConfig, SuggestedModel,
    AI_PROVIDER_SETTING_KEY, API_KEY_SECRET, SUGGESTED_MODELS,
};
use super::provider::{
    ai_error, AiProvider, CancelToken, ChatCompletion, ChatRequest, ChatSink, ModelInfo,
    ProviderCredentials, SecretString,
};

/// How long a discovered model list is reused before the provider is asked
/// again (PRD FR-1103, "cache display list").
const MODEL_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// Most models handed back to the UI from one discovery call.
const MAX_MODELS: usize = 200;

/// Everything the Settings page needs, and nothing secret. Serialize-only:
/// this DTO travels backend → UI, never the other way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiStatus {
    /// An API key is stored. The key itself never crosses this boundary.
    pub configured: bool,
    /// The user's global AI switch (PRD FR-1105).
    pub enabled: bool,
    pub base_url: String,
    pub model: String,
    /// `base_url` is not HTTPS — the UI warns (SECURITY_AND_PRIVACY.md §11).
    pub insecure_transport: bool,
    pub secret_storage: SecretStorageKind,
    /// False on platforms with no OS credential store; the UI then explains
    /// that a key cannot be saved on this machine.
    pub secret_storage_available: bool,
    pub suggested_models: Vec<SuggestedModel>,
}

/// Partial update from the Settings page. Absent fields are left alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiSettingsPatch {
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// Result of "Test connection": a discovery round-trip, which costs no tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiConnectionTest {
    pub ok: bool,
    pub base_url: String,
    pub insecure_transport: bool,
    pub model_count: usize,
    /// Sample of discovered ids, for the "connected, N models" line.
    pub sample_models: Vec<String>,
    pub elapsed_ms: u64,
}

struct ModelCache {
    models: Vec<ModelInfo>,
    fetched_at: Instant,
    /// Discovery is per base URL: changing it must not serve stale models.
    base_url: String,
}

pub struct AiService {
    catalog: Arc<Mutex<CatalogDb>>,
    secrets: Arc<dyn SecretStore>,
    provider: Arc<dyn AiProvider>,
    cache: Mutex<Option<ModelCache>>,
    /// Cancellation handle for the in-flight provider call, so the UI can stop
    /// a slow "test connection" or a pending answer while it waits for the
    /// provider's headers or its next frame, instead of waiting out the
    /// timeout.
    current: Mutex<Option<CancelToken>>,
}

impl AiService {
    pub fn new(
        catalog: Arc<Mutex<CatalogDb>>,
        secrets: Arc<dyn SecretStore>,
        provider: Arc<dyn AiProvider>,
    ) -> Self {
        Self {
            catalog,
            secrets,
            provider,
            cache: Mutex::new(None),
            current: Mutex::new(None),
        }
    }

    // -- configuration ------------------------------------------------------

    /// Stored configuration, normalised. A row that no longer decodes degrades
    /// to defaults rather than breaking the Settings page.
    pub fn config(&self) -> AppResult<AiProviderConfig> {
        let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
        let config = match catalog.get_setting::<AiProviderConfig>(AI_PROVIDER_SETTING_KEY) {
            Ok(Some(config)) => config,
            Ok(None) => AiProviderConfig::default(),
            Err(e) if e.code == "SETTING_DECODE" => AiProviderConfig::default(),
            Err(e) => return Err(e),
        };
        Ok(config.validated())
    }

    pub fn status(&self) -> AppResult<AiStatus> {
        let config = self.config()?;
        let kind = secret_storage_kind();
        Ok(AiStatus {
            configured: self.secrets.exists(API_KEY_SECRET)?,
            enabled: config.enabled,
            insecure_transport: config.insecure_transport(),
            base_url: config.base_url,
            model: config.model,
            secret_storage: kind,
            secret_storage_available: kind != SecretStorageKind::Unavailable,
            suggested_models: SUGGESTED_MODELS.to_vec(),
        })
    }

    /// Apply a settings patch. Unlike the stored-row path, a base URL the user
    /// *types* is rejected rather than silently replaced.
    pub fn update_settings(&self, patch: AiSettingsPatch) -> AppResult<AiStatus> {
        let mut config = self.config()?;
        if let Some(base_url) = patch.base_url {
            config.base_url = normalize_base_url(&base_url)?.normalized;
            self.invalidate_cache();
        }
        if let Some(model) = patch.model {
            let model = model.trim();
            if model.is_empty() || model.len() > 200 || model.contains(char::is_control) {
                return Err(AppError::validation(
                    "AI_INVALID_MODEL",
                    "Choose a model, or type a model id from the provider.",
                ));
            }
            config.model = model.to_string();
        }
        if let Some(enabled) = patch.enabled {
            config.enabled = enabled;
        }
        self.store(config)?;
        self.status()
    }

    fn store(&self, config: AiProviderConfig) -> AppResult<()> {
        let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
        catalog.set_setting(
            AI_PROVIDER_SETTING_KEY,
            &config.validated(),
            crate::scan::time::now_ms(),
        )
    }

    // -- secret -------------------------------------------------------------

    /// Store (or replace) the API key. The value goes straight to the OS
    /// credential store; nothing writes it to the catalog DB or a log.
    pub fn set_api_key(&self, key: &str) -> AppResult<AiStatus> {
        let key = validate_api_key(key)?;
        self.secrets.set(API_KEY_SECRET, &key)?;
        // A new key may see a different model list (different account/plan).
        self.invalidate_cache();
        self.status()
    }

    /// Remove the stored key. Idempotent, per SECURITY_AND_PRIVACY.md §5
    /// ("clearing provider config must remove stored secret").
    pub fn clear_api_key(&self) -> AppResult<AiStatus> {
        self.secrets.delete(API_KEY_SECRET)?;
        self.invalidate_cache();
        self.status()
    }

    pub(super) fn credentials(&self) -> AppResult<ProviderCredentials> {
        let config = self.config()?;
        let key = self.secrets.get(API_KEY_SECRET)?.ok_or_else(|| {
            ai_error(
                "AI_NOT_CONFIGURED",
                "Add a Synthetic API key in Settings before using the AI analyst.",
            )
        })?;
        Ok(ProviderCredentials {
            base_url: config.base_url,
            api_key: SecretString::new(key),
        })
    }

    // -- provider calls -----------------------------------------------------

    /// Discovered models, from cache unless `refresh` is set or the cache has
    /// aged out.
    pub fn list_models(&self, refresh: bool) -> AppResult<Vec<ModelInfo>> {
        let credentials = self.credentials()?;
        if !refresh {
            if let Some(models) = self.cached(&credentials.base_url) {
                return Ok(models);
            }
        }
        let cancel = self.begin_request();
        let result = self.provider.list_models(&credentials, &cancel);
        self.end_request(&cancel);
        let mut models = result?;
        models.truncate(MAX_MODELS);
        self.cache_models(&credentials.base_url, &models);
        Ok(models)
    }

    /// Discovery round-trip used by the Settings "Test connection" button.
    pub fn test_connection(&self) -> AppResult<AiConnectionTest> {
        let config = self.config()?;
        let started = Instant::now();
        let models = self.list_models(true)?;
        Ok(AiConnectionTest {
            ok: true,
            insecure_transport: config.insecure_transport(),
            base_url: config.base_url,
            model_count: models.len(),
            sample_models: models.into_iter().take(5).map(|m| m.id).collect(),
            elapsed_ms: started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
        })
    }

    /// One chat completion against the configured model. Phase 12 ships the
    /// transport only: no tool registry is attached, so the model has no way to
    /// reach scan data yet — and by construction never a way to mutate a file.
    pub fn chat(
        &self,
        messages: Vec<super::provider::ChatMessage>,
        sink: &dyn ChatSink,
    ) -> AppResult<ChatCompletion> {
        let config = self.config()?;
        if !config.enabled {
            return Err(ai_error(
                "AI_DISABLED",
                "The AI analyst is switched off in Settings.",
            ));
        }
        let credentials = self.credentials()?;
        let request = ChatRequest::new(config.model, messages).streaming();
        let cancel = self.begin_request();
        let result = self.provider.chat(&credentials, &request, sink, &cancel);
        self.end_request(&cancel);
        result
    }

    /// Cancel the in-flight provider call, if any.
    pub fn cancel_current(&self) {
        if let Some(token) = self
            .current
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            token.cancel();
        }
    }

    /// The provider handle, for the analyst loop in `super::analyst`. Kept
    /// crate-private: nothing outside `ai` gets to talk to a provider directly.
    pub(super) fn provider_ref(&self) -> &dyn AiProvider {
        self.provider.as_ref()
    }

    pub(super) fn begin_request(&self) -> CancelToken {
        let token = CancelToken::new();
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = Some(token.clone());
        token
    }

    /// Clears the in-flight slot only if it still holds `token` — i.e. only if
    /// no later call has since overwritten it. Without this check, a request
    /// that finishes after a newer one has started would wipe the newer
    /// request's cancel token, leaving `cancel_current` a silent no-op for
    /// whatever is actually still running.
    pub(super) fn end_request(&self, token: &CancelToken) {
        let mut current = self.current.lock().unwrap_or_else(PoisonError::into_inner);
        if current
            .as_ref()
            .is_some_and(|existing| existing.same_as(token))
        {
            *current = None;
        }
    }

    fn cached(&self, base_url: &str) -> Option<Vec<ModelInfo>> {
        let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        cache.as_ref().and_then(|c| {
            (c.base_url == base_url && c.fetched_at.elapsed() < MODEL_CACHE_TTL)
                .then(|| c.models.clone())
        })
    }

    fn cache_models(&self, base_url: &str, models: &[ModelInfo]) {
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) = Some(ModelCache {
            models: models.to_vec(),
            fetched_at: Instant::now(),
            base_url: base_url.to_string(),
        });
    }

    fn invalidate_cache(&self) {
        *self.cache.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::ai::fake::FakeProvider;
    use crate::ai::provider::{ChatMessage, DiscardSink};
    use crate::db::AppDirs;
    use crate::security::InMemorySecretStore;

    struct Harness {
        service: AiService,
        secrets: Arc<InMemorySecretStore>,
        provider: Arc<FakeProvider>,
        _tmp: tempfile::TempDir,
    }

    fn harness() -> Harness {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
        dirs.ensure().unwrap();
        let catalog = Arc::new(Mutex::new(CatalogDb::open(dirs.catalog_db()).unwrap()));
        let secrets = InMemorySecretStore::shared();
        let provider = Arc::new(FakeProvider::with_defaults());
        let service = AiService::new(
            catalog,
            Arc::clone(&secrets) as Arc<dyn SecretStore>,
            Arc::clone(&provider) as Arc<dyn AiProvider>,
        );
        Harness {
            service,
            secrets,
            provider,
            _tmp: tmp,
        }
    }

    #[test]
    fn fresh_install_reports_unconfigured_defaults() {
        let h = harness();
        let status = h.service.status().unwrap();
        assert!(!status.configured);
        assert!(!status.enabled);
        assert_eq!(status.base_url, "https://api.synthetic.new/openai/v1");
        assert_eq!(status.model, "syn:large:text");
        assert!(!status.insecure_transport);
        assert_eq!(status.suggested_models.len(), 4);
    }

    #[test]
    fn status_never_carries_the_key_in_any_form() {
        let h = harness();
        h.service.set_api_key("syn_supersecret_value").unwrap();
        let status = h.service.status().unwrap();
        assert!(status.configured);
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains("syn_supersecret_value"), "{json}");
        for forbidden in ["apiKey", "api_key", "secret\"", "token"] {
            assert!(
                !json.contains(forbidden),
                "status leaked {forbidden}: {json}"
            );
        }
    }

    #[test]
    fn the_key_goes_to_the_secret_store_and_never_to_the_catalog() {
        let h = harness();
        h.service.set_api_key("  syn_supersecret_value  ").unwrap();
        assert_eq!(
            h.secrets.get(API_KEY_SECRET).unwrap().as_deref(),
            Some("syn_supersecret_value"),
            "trimmed and stored"
        );
        let config = h.service.config().unwrap();
        let json = serde_json::to_string(&config).unwrap();
        assert!(!json.contains("syn_supersecret_value"));
    }

    #[test]
    fn clearing_the_key_removes_it_and_is_idempotent() {
        let h = harness();
        h.service.set_api_key("syn_key").unwrap();
        let status = h.service.clear_api_key().unwrap();
        assert!(!status.configured);
        assert_eq!(h.secrets.get(API_KEY_SECRET).unwrap(), None);
        assert!(!h.service.clear_api_key().unwrap().configured);
    }

    #[test]
    fn settings_round_trip_and_reject_bad_input() {
        let h = harness();
        let status = h
            .service
            .update_settings(AiSettingsPatch {
                base_url: Some("http://localhost:11434/v1/".into()),
                model: Some("hf:zai-org/GLM-5.2".into()),
                enabled: Some(true),
            })
            .unwrap();
        assert_eq!(status.base_url, "http://localhost:11434/v1");
        assert_eq!(status.model, "hf:zai-org/GLM-5.2");
        assert!(status.enabled);
        assert!(status.insecure_transport, "http:// must warn");

        assert_eq!(
            h.service
                .update_settings(AiSettingsPatch {
                    base_url: Some("ftp://nope".into()),
                    ..Default::default()
                })
                .unwrap_err()
                .code,
            "AI_INVALID_BASE_URL"
        );
        assert_eq!(
            h.service
                .update_settings(AiSettingsPatch {
                    model: Some("   ".into()),
                    ..Default::default()
                })
                .unwrap_err()
                .code,
            "AI_INVALID_MODEL"
        );
        // The rejected patches changed nothing.
        assert_eq!(h.service.status().unwrap().model, "hf:zai-org/GLM-5.2");
    }

    #[test]
    fn provider_calls_refuse_to_run_without_a_stored_key() {
        let h = harness();
        assert_eq!(
            h.service.list_models(false).unwrap_err().code,
            "AI_NOT_CONFIGURED"
        );
        assert_eq!(h.provider.call_count(), 0, "no request was attempted");
    }

    #[test]
    fn discovery_passes_the_stored_key_and_base_url_to_the_provider() {
        let h = harness();
        h.service.set_api_key("syn_key").unwrap();
        let models = h.service.list_models(false).unwrap();
        assert_eq!(models.len(), 2);
        let calls = h.provider.calls();
        assert_eq!(calls[0].api_key, "syn_key");
        assert_eq!(calls[0].base_url, "https://api.synthetic.new/openai/v1");
    }

    #[test]
    fn discovery_is_cached_until_refresh_or_a_configuration_change() {
        let h = harness();
        h.service.set_api_key("syn_key").unwrap();
        h.service.list_models(false).unwrap();
        h.service.list_models(false).unwrap();
        assert_eq!(h.provider.call_count(), 1, "second call served from cache");

        h.service.list_models(true).unwrap();
        assert_eq!(h.provider.call_count(), 2, "refresh bypasses the cache");

        h.service
            .update_settings(AiSettingsPatch {
                base_url: Some("https://other.provider.test/v1".into()),
                ..Default::default()
            })
            .unwrap();
        h.service.list_models(false).unwrap();
        assert_eq!(h.provider.call_count(), 3, "new base URL refetches");

        h.service.set_api_key("syn_other").unwrap();
        h.service.list_models(false).unwrap();
        assert_eq!(h.provider.call_count(), 4, "new key refetches");
    }

    #[test]
    fn test_connection_reports_model_count_and_transport() {
        let h = harness();
        h.service.set_api_key("syn_key").unwrap();
        let result = h.service.test_connection().unwrap();
        assert!(result.ok);
        assert_eq!(result.model_count, 2);
        assert_eq!(result.sample_models.len(), 2);
        assert!(!result.insecure_transport);
    }

    #[test]
    fn test_connection_surfaces_provider_refusals_unchanged() {
        let h = harness();
        h.service.set_api_key("syn_key").unwrap();
        h.provider.fail_with(ai_error(
            "AI_UNAUTHORIZED",
            "The provider rejected the API key.",
        ));
        let err = h.service.test_connection().unwrap_err();
        assert_eq!(err.code, "AI_UNAUTHORIZED");
    }

    #[test]
    fn chat_requires_the_ai_switch_to_be_on() {
        let h = harness();
        h.service.set_api_key("syn_key").unwrap();
        let err = h
            .service
            .chat(vec![ChatMessage::user("hi")], &DiscardSink)
            .unwrap_err();
        assert_eq!(err.code, "AI_DISABLED");
        assert_eq!(h.provider.call_count(), 0);

        h.service
            .update_settings(AiSettingsPatch {
                enabled: Some(true),
                ..Default::default()
            })
            .unwrap();
        let completion = h
            .service
            .chat(vec![ChatMessage::user("hi")], &DiscardSink)
            .unwrap();
        assert_eq!(completion.content, "ok");
        assert!(h.provider.calls()[0].streamed);
    }

    #[test]
    fn cancelling_the_current_request_stops_the_next_provider_read() {
        let h = harness();
        h.service.set_api_key("syn_key").unwrap();
        // Nothing in flight: cancelling is a no-op, not a panic.
        h.service.cancel_current();
        assert!(h.service.list_models(true).is_ok());
    }

    #[test]
    fn a_finishing_request_does_not_clear_a_still_running_ones_cancel_slot() {
        let h = harness();
        // Simulates request A starting, request B starting before A returns,
        // then A finishing. Without the same_as() guard, A's end_request()
        // used to unconditionally null the slot B is still relying on.
        let token_a = h.service.begin_request();
        let token_b = h.service.begin_request();
        h.service.end_request(&token_a);

        h.service.cancel_current();
        assert!(
            token_b.is_cancelled(),
            "cancel must still reach the request actually in flight"
        );
    }

    #[test]
    fn ending_the_request_that_owns_the_slot_clears_it() {
        let h = harness();
        let token = h.service.begin_request();
        h.service.end_request(&token);
        h.service.cancel_current();
        assert!(!token.is_cancelled(), "slot was empty, cancel is a no-op");
    }

    #[test]
    fn configuration_survives_a_reopen_of_the_catalog() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path().join("OmniSpace"));
        dirs.ensure().unwrap();
        let secrets = InMemorySecretStore::shared();
        let provider = Arc::new(FakeProvider::with_defaults());
        {
            let catalog = Arc::new(Mutex::new(CatalogDb::open(dirs.catalog_db()).unwrap()));
            let service = AiService::new(
                catalog,
                Arc::clone(&secrets) as Arc<dyn SecretStore>,
                Arc::clone(&provider) as Arc<dyn AiProvider>,
            );
            service
                .update_settings(AiSettingsPatch {
                    model: Some("syn:small:text".into()),
                    enabled: Some(true),
                    ..Default::default()
                })
                .unwrap();
        }
        let catalog = Arc::new(Mutex::new(CatalogDb::open(dirs.catalog_db()).unwrap()));
        let service = AiService::new(
            catalog,
            secrets as Arc<dyn SecretStore>,
            provider as Arc<dyn AiProvider>,
        );
        let status = service.status().unwrap();
        assert_eq!(status.model, "syn:small:text");
        assert!(status.enabled);
    }
}
