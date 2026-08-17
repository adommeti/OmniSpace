//! Secret storage and privilege boundaries. Secrets never leave the backend.
//!
//! One trait, three implementations (ADR-013):
//!
//! * [`OsSecretStore`] — Windows Credential Manager / macOS Keychain via
//!   `keyring-core` and the platform store crate. The production path.
//! * [`UnavailableSecretStore`] — every other platform. Refuses loudly rather
//!   than writing a key somewhere unprotected; the UI reports
//!   "secret storage unavailable" instead of pretending the key was saved.
//! * [`InMemorySecretStore`] — tests and headless tooling. Process-local.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::error::{AppError, AppResult, ErrorCategory};

mod os_store;

pub use os_store::{secret_storage_kind, OsSecretStore, SecretStorageKind};

/// Backend-only secret store (Windows Credential Manager / OS keychain).
/// The frontend only ever sees presence/absence, never values.
pub trait SecretStore: Send + Sync {
    fn set(&self, key: &str, value: &str) -> AppResult<()>;
    /// The stored value, or `None` when nothing is stored under `key`.
    ///
    /// Callers must treat the result as a secret: never log it, never put it in
    /// an [`AppError`], never return it across the IPC boundary.
    fn get(&self, key: &str) -> AppResult<Option<String>>;
    fn exists(&self, key: &str) -> AppResult<bool>;
    /// Removing a key that is not there is success, not an error: "clear" must
    /// be idempotent so a half-configured provider can always be reset.
    fn delete(&self, key: &str) -> AppResult<()>;
}

/// Refusal used by the platforms with no supported OS credential store.
pub fn secret_store_unavailable() -> AppError {
    AppError::new(
        ErrorCategory::Internal,
        "SECRET_STORE_UNAVAILABLE",
        "This platform has no supported secure credential store.",
    )
    .with_details(
        "OmniSpace stores the API key in the Windows Credential Manager (macOS Keychain during \
         development) and will not fall back to writing it unprotected.",
    )
}

/// Process-local store for tests and headless tooling. Never used in a build
/// the user runs: `AppState` picks [`OsSecretStore`] or
/// [`UnavailableSecretStore`].
#[derive(Default)]
pub struct InMemorySecretStore {
    values: Mutex<HashMap<String, String>>,
}

impl InMemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn shared() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, String>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SecretStore for InMemorySecretStore {
    fn set(&self, key: &str, value: &str) -> AppResult<()> {
        self.lock().insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn get(&self, key: &str) -> AppResult<Option<String>> {
        Ok(self.lock().get(key).cloned())
    }

    fn exists(&self, key: &str) -> AppResult<bool> {
        Ok(self.lock().contains_key(key))
    }

    fn delete(&self, key: &str) -> AppResult<()> {
        self.lock().remove(key);
        Ok(())
    }
}

/// Store for platforms without a supported OS keychain. Reads report "nothing
/// stored"; writes fail with [`secret_store_unavailable`].
pub struct UnavailableSecretStore;

impl SecretStore for UnavailableSecretStore {
    fn set(&self, _key: &str, _value: &str) -> AppResult<()> {
        Err(secret_store_unavailable())
    }

    fn get(&self, _key: &str) -> AppResult<Option<String>> {
        Ok(None)
    }

    fn exists(&self, _key: &str) -> AppResult<bool> {
        Ok(false)
    }

    fn delete(&self, _key: &str) -> AppResult<()> {
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_round_trips_and_deletes_idempotently() {
        let store = InMemorySecretStore::new();
        assert!(!store.exists("k").unwrap());
        assert_eq!(store.get("k").unwrap(), None);
        store.set("k", "value").unwrap();
        assert!(store.exists("k").unwrap());
        assert_eq!(store.get("k").unwrap().as_deref(), Some("value"));
        store.delete("k").unwrap();
        store.delete("k").unwrap();
        assert!(!store.exists("k").unwrap());
    }

    #[test]
    fn unavailable_store_refuses_writes_and_reports_nothing_stored() {
        let store = UnavailableSecretStore;
        let err = store.set("k", "value").unwrap_err();
        assert_eq!(err.code, "SECRET_STORE_UNAVAILABLE");
        assert!(!store.exists("k").unwrap());
        assert_eq!(store.get("k").unwrap(), None);
        // Clearing is still a no-op success, so the UI's "remove key" path works.
        store.delete("k").unwrap();
    }
}
