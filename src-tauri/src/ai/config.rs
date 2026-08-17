//! Non-secret AI provider configuration (PRD FR-1101/FR-1102).
//!
//! The base URL and model live in the catalog `settings` table like every other
//! preference. The API key does not: it goes to the OS credential store under
//! [`API_KEY_SECRET`] and is read only by [`super::service::AiService`] when it
//! is about to build a request.

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

/// Catalog settings key for the provider configuration blob.
pub const AI_PROVIDER_SETTING_KEY: &str = "ai.provider";

/// Service name the OS credential store files the key under.
pub const SECRET_SERVICE: &str = "OmniSpace AI";
/// Credential key (the "user" half of the credential) for the provider key.
pub const API_KEY_SECRET: &str = "synthetic.api-key";

/// Synthetic's OpenAI-compatible base URL, from the current API reference
/// (docs.synthetic.new, "Chat Completions" → Example Request):
/// `https://api.synthetic.new/openai/v1` with `/chat/completions` and `/models`
/// hanging off it. Configurable, because this is exactly the sort of value that
/// moves.
pub const DEFAULT_BASE_URL: &str = "https://api.synthetic.new/openai/v1";

/// Default model. A `syn:` alias rather than a pinned `hf:` id on purpose:
/// Synthetic's own docs warn that pinned model names 404 when models rotate
/// out, while the aliases follow the current recommended model.
pub const DEFAULT_MODEL: &str = "syn:large:text";

/// Longest API key this build will accept. Synthetic keys are ~40 characters;
/// the ceiling exists so a paste accident cannot push a megabyte into the
/// credential store (Windows Credential Manager caps blobs at 2.5 KB).
pub const MAX_API_KEY_LEN: usize = 512;

/// A `syn:` alias worth suggesting, alongside whatever `/models` returns.
/// Serialize-only: the fields are `&'static str` compile-time constants, never
/// something a client sends back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestedModel {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
}

/// The four current Synthetic aliases (Available Models, "SYN Aliases").
/// Suggestions only — discovery still drives the list the user picks from.
pub const SUGGESTED_MODELS: [SuggestedModel; 4] = [
    SuggestedModel {
        id: "syn:large:text",
        label: "Large text",
        description: "Recommended for analysis. Routes to the current large text model.",
    },
    SuggestedModel {
        id: "syn:small:text",
        label: "Small text",
        description: "Faster and cheaper for short questions.",
    },
    SuggestedModel {
        id: "syn:large:vision",
        label: "Large vision",
        description: "Vision-capable; OmniSpace never sends images.",
    },
    SuggestedModel {
        id: "syn:small:vision",
        label: "Small vision",
        description: "Smaller vision-capable model.",
    },
];

/// Stored provider configuration. No secret field exists here by design — the
/// catalog DB is unencrypted, user-readable storage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiProviderConfig {
    /// Schema version, always written as `1` (private, like `AppSettings`).
    version: u8,
    pub base_url: String,
    pub model: String,
    /// Global AI off switch (PRD FR-1105). Off until the user turns it on.
    pub enabled: bool,
}

impl Default for AiProviderConfig {
    fn default() -> Self {
        Self {
            version: 1,
            base_url: DEFAULT_BASE_URL.to_string(),
            model: DEFAULT_MODEL.to_string(),
            enabled: false,
        }
    }
}

impl AiProviderConfig {
    /// Normalise a stored or client-supplied config. Unparseable values fall
    /// back to the defaults rather than failing: a bad row must not lock the
    /// user out of the Settings page (same rule as `AppSettings`).
    pub fn validated(mut self) -> Self {
        self.version = 1;
        self.base_url = match normalize_base_url(&self.base_url) {
            Ok(url) => url.normalized,
            Err(_) => DEFAULT_BASE_URL.to_string(),
        };
        let model = self.model.trim();
        self.model = if model.is_empty() || model.len() > 200 || model.contains(char::is_control) {
            DEFAULT_MODEL.to_string()
        } else {
            model.to_string()
        };
        self
    }

    /// True when the configured base URL is not HTTPS (development override).
    pub fn insecure_transport(&self) -> bool {
        !self.base_url.starts_with("https://")
    }
}

/// A base URL that passed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedBaseUrl {
    /// Trailing slashes removed, so `{normalized}/chat/completions` is exact.
    pub normalized: String,
    pub https: bool,
}

/// Validate and normalise a user-supplied base URL.
///
/// Rejects anything that is not `http`/`https`, carries embedded credentials,
/// or brings a query/fragment along — all three would end up concatenated into
/// every request path. Plain `http` is *allowed* (documented development
/// override, PRD FR-1101) but reported so the UI can warn.
pub fn normalize_base_url(raw: &str) -> AppResult<NormalizedBaseUrl> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid_base_url("Enter the provider's base URL."));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|_| invalid_base_url("That is not a valid URL. Include the scheme, e.g. https://api.synthetic.new/openai/v1."))?;
    let https = match parsed.scheme() {
        "https" => true,
        "http" => false,
        _ => return Err(invalid_base_url(
            "The base URL must start with https:// (or http:// for a local development server).",
        )),
    };
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err(invalid_base_url("The base URL has no host."));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(invalid_base_url(
            "Remove the username/password from the URL. The API key is stored separately.",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(invalid_base_url(
            "The base URL must not contain a query string or fragment.",
        ));
    }
    let normalized = parsed.as_str().trim_end_matches('/').to_string();
    Ok(NormalizedBaseUrl { normalized, https })
}

/// Validate a pasted API key before it reaches the credential store. The value
/// is never echoed back in the error.
pub fn validate_api_key(raw: &str) -> AppResult<String> {
    let key = raw.trim();
    if key.is_empty() {
        return Err(AppError::validation(
            "AI_INVALID_API_KEY",
            "Paste an API key, or use Clear to remove the stored one.",
        ));
    }
    if key.len() > MAX_API_KEY_LEN {
        return Err(AppError::validation(
            "AI_INVALID_API_KEY",
            format!("That key is longer than {MAX_API_KEY_LEN} characters."),
        ));
    }
    if key.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(AppError::validation(
            "AI_INVALID_API_KEY",
            "That key contains spaces or line breaks. Paste only the key value.",
        ));
    }
    Ok(key.to_string())
}

fn invalid_base_url(message: &str) -> AppError {
    AppError::validation("AI_INVALID_BASE_URL", message)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_current_synthetic_documentation() {
        let config = AiProviderConfig::default();
        assert_eq!(config.base_url, "https://api.synthetic.new/openai/v1");
        assert_eq!(config.model, "syn:large:text");
        assert!(!config.enabled, "AI is off until the user enables it");
        assert!(!config.insecure_transport());
    }

    #[test]
    fn base_urls_are_normalised_without_trailing_slashes() {
        let url = normalize_base_url("  https://api.synthetic.new/openai/v1///  ").unwrap();
        assert_eq!(url.normalized, "https://api.synthetic.new/openai/v1");
        assert!(url.https);
    }

    #[test]
    fn http_is_allowed_but_flagged_as_insecure() {
        let url = normalize_base_url("http://localhost:11434/v1").unwrap();
        assert_eq!(url.normalized, "http://localhost:11434/v1");
        assert!(!url.https);
        let config = AiProviderConfig {
            base_url: url.normalized,
            ..AiProviderConfig::default()
        };
        assert!(config.insecure_transport());
    }

    #[test]
    fn hostile_base_urls_are_rejected() {
        for raw in [
            "",
            "   ",
            "not a url",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://example.com/v1",
            "https://user:secret@api.synthetic.new/v1",
            "https://api.synthetic.new/v1?key=leak",
            "https://api.synthetic.new/v1#frag",
        ] {
            let err = normalize_base_url(raw).unwrap_err();
            assert_eq!(err.code, "AI_INVALID_BASE_URL", "accepted {raw:?}");
        }
    }

    #[test]
    fn invalid_stored_config_degrades_to_defaults_instead_of_failing() {
        let config = AiProviderConfig {
            version: 99,
            base_url: "ftp://nope".to_string(),
            model: "   ".to_string(),
            enabled: true,
        }
        .validated();
        assert_eq!(config.base_url, DEFAULT_BASE_URL);
        assert_eq!(config.model, DEFAULT_MODEL);
        assert!(config.enabled, "the user's on/off choice is preserved");
        assert_eq!(serde_json::to_value(&config).unwrap()["version"], 1);
    }

    #[test]
    fn config_serialises_camel_case_and_carries_no_secret_field() {
        let json = serde_json::to_value(AiProviderConfig::default()).unwrap();
        assert!(json.get("baseUrl").is_some());
        assert!(json.get("model").is_some());
        assert!(json.get("enabled").is_some());
        for forbidden in ["apiKey", "api_key", "key", "secret", "token"] {
            assert!(json.get(forbidden).is_none(), "leaked {forbidden}");
        }
    }

    #[test]
    fn api_keys_are_validated_without_echoing_the_value() {
        assert_eq!(validate_api_key("  syn_abc123  ").unwrap(), "syn_abc123");
        for raw in [
            "",
            "   ",
            "syn abc",
            "syn\nabc",
            &"x".repeat(MAX_API_KEY_LEN + 1),
        ] {
            let err = validate_api_key(raw).unwrap_err();
            assert_eq!(err.code, "AI_INVALID_API_KEY");
            assert!(!err.message.contains(raw.trim()) || raw.trim().is_empty());
        }
    }

    #[test]
    fn suggested_models_are_syn_aliases_not_pinned_ids() {
        for model in SUGGESTED_MODELS {
            assert!(model.id.starts_with("syn:"), "{} is pinned", model.id);
        }
    }
}
