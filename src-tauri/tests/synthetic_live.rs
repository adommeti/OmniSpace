//! Opt-in live smoke test against the real Synthetic API.
//!
//! TEST_STRATEGY.md: "Live Synthetic tests are opt-in smoke tests with a secret
//! in CI, never required for normal PR validation." This file therefore *skips*
//! (printing why) unless a developer key is in the environment:
//!
//! ```text
//! SYNTHETIC_API_KEY=syn_... cargo test --test synthetic_live -- --nocapture
//! ```
//!
//! Every other test in the suite uses `ai::fake::FakeProvider` and opens no
//! socket at all.

use std::sync::Mutex;

use omnispace_lib::ai::config::DEFAULT_BASE_URL;
use omnispace_lib::ai::provider::{
    AiProvider, CancelToken, ChatMessage, ChatRequest, ChatSink, ProviderCredentials, SecretString,
};
use omnispace_lib::ai::synthetic::SyntheticProvider;

fn developer_key() -> Option<String> {
    for name in ["OMNISPACE_SYNTHETIC_API_KEY", "SYNTHETIC_API_KEY"] {
        if let Ok(key) = std::env::var(name) {
            let key = key.trim().to_string();
            if !key.is_empty() {
                return Some(key);
            }
        }
    }
    None
}

fn base_url() -> String {
    std::env::var("OMNISPACE_SYNTHETIC_BASE_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_BASE_URL.to_string())
}

#[derive(Default)]
struct Collect(Mutex<String>);

impl ChatSink for Collect {
    fn delta(&self, text: &str) {
        #[allow(clippy::unwrap_used)]
        self.0.lock().unwrap().push_str(text);
    }
}

#[test]
#[allow(clippy::unwrap_used)]
fn live_discovery_and_streamed_chat() {
    let Some(key) = developer_key() else {
        println!(
            "SKIP: live Synthetic smoke test. Set SYNTHETIC_API_KEY to run it; \
             the rest of the suite uses the fake provider."
        );
        return;
    };
    let credentials = ProviderCredentials {
        base_url: base_url(),
        api_key: SecretString::new(key),
    };
    let provider = SyntheticProvider::new().unwrap();
    let cancel = CancelToken::new();

    let models = provider.list_models(&credentials, &cancel).unwrap();
    assert!(!models.is_empty(), "provider returned no models");
    println!("discovered {} models", models.len());

    // `syn:small:text` rather than a pinned `hf:` id: Synthetic rotates pinned
    // models out, and this test should not start 404ing when it happens.
    let request = ChatRequest::new(
        "syn:small:text",
        vec![ChatMessage::user("Reply with the single word: ready")],
    )
    .streaming();
    let sink = Collect::default();
    let completion = provider
        .chat(&credentials, &request, &sink, &cancel)
        .unwrap();
    assert!(!completion.content.trim().is_empty(), "empty answer");
    assert_eq!(
        completion.content,
        *sink.0.lock().unwrap(),
        "streamed deltas must reassemble into the returned answer"
    );
}
