//! Non-secret runtime information for the UI and diagnostics export.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Platform {
    Windows,
    Macos,
    Linux,
    Other,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Macos
        } else if cfg!(target_os = "linux") {
            Platform::Linux
        } else {
            Platform::Other
        }
    }
}

/// Mirrors `AppInfo` in `src/lib/tauri/dto/app.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub platform: Platform,
    pub debug_build: bool,
    /// The production scanner is Windows-only.
    pub scanner_available: bool,
}

pub fn app_info() -> AppInfo {
    let platform = Platform::current();
    AppInfo {
        name: "OmniSpace AI".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform,
        debug_build: cfg!(debug_assertions),
        scanner_available: matches!(platform, Platform::Windows),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn app_info_matches_frontend_contract() {
        let json = serde_json::to_value(app_info()).unwrap();
        for key in [
            "name",
            "version",
            "platform",
            "debugBuild",
            "scannerAvailable",
        ] {
            assert!(json.get(key).is_some(), "missing {key}");
        }
        assert_eq!(json["scannerAvailable"], cfg!(target_os = "windows"));
    }
}
