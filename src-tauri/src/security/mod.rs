//! Secret storage and privilege boundaries. Secrets never leave the backend.

use crate::error::AppResult;

/// Backend-only secret store (Windows Credential Manager / OS keychain later).
/// The frontend only ever sees presence/absence, never values.
pub trait SecretStore: Send + Sync {
    fn set(&self, key: &str, value: &str) -> AppResult<()>;
    fn exists(&self, key: &str) -> AppResult<bool>;
    fn delete(&self, key: &str) -> AppResult<()>;
}
