//! OS credential-store backing for [`SecretStore`] (ADR-013).
//!
//! `keyring-core` provides the storage-agnostic `Entry` API; the actual store
//! is registered once per process from the platform crate:
//! `windows-native-keyring-store` (Windows Credential Manager) or
//! `apple-native-keyring-store` (macOS Keychain, developer machines only).
//! Linux and everything else get no store at all — see
//! [`UnavailableSecretStore`](super::UnavailableSecretStore) — because writing
//! an API key to a plain file would be a silent downgrade of the guarantee the
//! Settings UI makes.

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult, ErrorCategory};

#[cfg(not(any(windows, target_os = "macos")))]
use super::secret_store_unavailable;
use super::SecretStore;

/// Which protected store the running build talks to. Reported to the UI so a
/// developer build on an unsupported platform explains itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SecretStorageKind {
    WindowsCredentialManager,
    MacosKeychain,
    Unavailable,
}

pub fn secret_storage_kind() -> SecretStorageKind {
    #[cfg(windows)]
    {
        SecretStorageKind::WindowsCredentialManager
    }
    #[cfg(target_os = "macos")]
    {
        SecretStorageKind::MacosKeychain
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        SecretStorageKind::Unavailable
    }
}

/// Secrets stored in the OS credential store under `service`/`key`.
///
/// `Debug` prints the service name only — the struct holds no secret, and the
/// values it reads are never kept in it.
#[derive(Debug)]
pub struct OsSecretStore {
    service: String,
}

impl OsSecretStore {
    /// Register the platform store (once per process) and return a handle.
    /// Fails on platforms with no supported store rather than degrading.
    pub fn new(service: impl Into<String>) -> AppResult<Self> {
        install_default_store()?;
        Ok(Self {
            service: service.into(),
        })
    }

    fn entry(&self, key: &str) -> AppResult<keyring_core::Entry> {
        keyring_core::Entry::new(&self.service, key).map_err(|err| store_error("open", &err))
    }
}

impl SecretStore for OsSecretStore {
    fn set(&self, key: &str, value: &str) -> AppResult<()> {
        self.entry(key)?
            .set_password(value)
            .map_err(|err| store_error("write", &err))
    }

    fn get(&self, key: &str) -> AppResult<Option<String>> {
        match self.entry(key)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(err) => Err(store_error("read", &err)),
        }
    }

    fn exists(&self, key: &str) -> AppResult<bool> {
        Ok(self.get(key)?.is_some())
    }

    fn delete(&self, key: &str) -> AppResult<()> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(err) => Err(store_error("delete", &err)),
        }
    }
}

/// `keyring_core::Error` variants can carry the credential payload
/// (`BadEncoding`), so only the variant name is ever reported — never the
/// error's own `Display`, which is how a key would end up in a log line.
fn store_error(action: &str, err: &keyring_core::Error) -> AppError {
    let variant = match err {
        keyring_core::Error::NoEntry => "no entry",
        keyring_core::Error::Ambiguous(_) => "ambiguous credential",
        keyring_core::Error::BadEncoding(_) => "stored value is not valid UTF-8",
        keyring_core::Error::TooLong(_, _) => "value too long for this store",
        keyring_core::Error::Invalid(_, _) => "value rejected by the store",
        keyring_core::Error::NoDefaultStore => "no credential store registered",
        keyring_core::Error::NotSupportedByStore(_) => "operation not supported by this store",
        _ => "credential store failure",
    };
    AppError::new(
        ErrorCategory::Internal,
        "SECRET_STORE_FAILED",
        "The OS credential store could not be updated.",
    )
    .with_details(format!("could not {action} the credential: {variant}"))
}

#[cfg(any(windows, target_os = "macos"))]
fn install_default_store() -> AppResult<()> {
    static INSTALLED: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    let outcome = INSTALLED.get_or_init(|| {
        #[cfg(windows)]
        let store = windows_native_keyring_store::Store::new();
        #[cfg(target_os = "macos")]
        let store = apple_native_keyring_store::keychain::Store::new();
        match store {
            Ok(store) => {
                keyring_core::set_default_store(store);
                Ok(())
            }
            Err(err) => Err(format!("{err:?}")),
        }
    });
    match outcome {
        Ok(()) => Ok(()),
        Err(details) => Err(AppError::new(
            ErrorCategory::Internal,
            "SECRET_STORE_UNAVAILABLE",
            "The OS credential store could not be opened.",
        )
        .with_details(details.clone())),
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn install_default_store() -> AppResult<()> {
    Err(secret_store_unavailable())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn storage_kind_matches_the_platform_this_build_targets() {
        let kind = secret_storage_kind();
        if cfg!(windows) {
            assert_eq!(kind, SecretStorageKind::WindowsCredentialManager);
        } else if cfg!(target_os = "macos") {
            assert_eq!(kind, SecretStorageKind::MacosKeychain);
        } else {
            assert_eq!(kind, SecretStorageKind::Unavailable);
        }
    }

    #[test]
    fn storage_kind_serialises_camel_case_for_the_ui() {
        let json = serde_json::to_value(SecretStorageKind::WindowsCredentialManager).unwrap();
        assert_eq!(json, serde_json::json!("windowsCredentialManager"));
    }

    /// The real store is never exercised in CI: a keychain write would prompt,
    /// and there is no store at all on the Linux job. This asserts the refusal
    /// path instead, which is the one that must not silently "succeed".
    #[cfg(not(any(windows, target_os = "macos")))]
    #[test]
    fn unsupported_platforms_refuse_to_construct_a_store() {
        let err = OsSecretStore::new("omnispace-test").unwrap_err();
        assert_eq!(err.code, "SECRET_STORE_UNAVAILABLE");
    }
}
