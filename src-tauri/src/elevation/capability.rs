//! What this build can honestly claim about elevation.
//!
//! Mirrors `operations::api::OperationCapabilities` (PRD FR-905): the UI asks
//! once, and hides what it cannot offer rather than presenting an action that
//! always fails. The difference is that every field here is a claim about a
//! *security* property, so each one is derived from something observable in
//! this binary rather than from what the roadmap intends:
//!
//! * `supported` — false off Windows, and false on Windows when the helper is
//!   missing or sits somewhere [`crate::elevation::launch`] refuses to launch
//!   from. There is no silent degradation: the refusal carries its reason, the
//!   way [`crate::security::UnavailableSecretStore`] refuses rather than
//!   writing a key somewhere unprotected.
//! * `signed` — always false. `src-tauri/tauri.conf.json` carries no signing
//!   configuration, so the UAC prompt says "Unknown publisher" (ADR-015
//!   decision 5). Reporting this as `true` "for now" would be the one lie that
//!   makes the whole capability probe worthless.
//! * `write_verbs_enabled` — read out of the linked protocol enum rather than
//!   assumed. In a default build `omnispace-helper` compiles without
//!   `elevated-writes`, so `Op` has exactly one variant and a `delete` payload
//!   does not deserialise (ADR-015 decision 5).

use serde::Serialize;

use crate::error::{AppError, ErrorCategory};

/// Reason reported on every platform that is not Windows.
///
/// ADR-005 already says non-Windows is a development platform only, and
/// ADR-015's whole mechanism — `ShellExecuteEx` with the `runas` verb, a
/// named-pipe server, a split UAC token — has no counterpart here. `sudo` is
/// not an equivalent and pretending otherwise would ship an untested privilege
/// path to the platform nobody runs the product on.
pub const NON_WINDOWS_REASON: &str =
    "Elevation is a Windows mechanism (UAC + a privileged helper). This platform has no \
     supported equivalent, so OmniSpace refuses rather than approximating one.";

/// Whether the shipped binary is Authenticode-signed.
///
/// A constant, not a probe, and deliberately so: there is no signing block in
/// `tauri.conf.json`, no NSIS/WiX configuration and no machine-wide install
/// location, so there is nothing a runtime check could discover. When signing
/// lands, this constant and the `elevated-writes` gate move together — that
/// pairing is ADR-015 decision 5, and splitting them would re-create exactly
/// the "unsigned binary that can delete as administrator" the decision exists
/// to prevent.
pub const BUILD_IS_SIGNED: bool = false;

/// Whether the linked helper protocol contains any verb that changes the disk.
///
/// Asked of `serde` rather than of a `cfg!`, because the `elevated-writes`
/// feature belongs to the *helper* crate: a `cfg!(feature = ...)` compiled here
/// would report this crate's features and would answer the wrong question. If a
/// `delete` payload will not deserialise, the variant is not in the binary, and
/// that is the property worth reporting (ADR-015 decision 5).
pub fn write_verbs_compiled_in() -> bool {
    serde_json::from_str::<omnispace_helper::protocol::Op>(r#"{"kind":"delete","path":"C:\\x"}"#)
        .is_ok()
}

/// What the elevation path can do in this build, on this machine.
///
/// `Serialize` only. This crosses the IPC boundary outward; nothing in the
/// webview may hand a capability set back in and have it believed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ElevationCapabilities {
    /// An elevated task can be requested at all.
    pub supported: bool,
    /// Why not, when `supported` is false. Always present as a field (`null`
    /// when supported) so the frontend contract is a stable shape rather than
    /// an optional the UI has to guess about.
    pub reason: Option<String>,
    /// The helper binary carries an Authenticode signature. Always false here;
    /// see [`BUILD_IS_SIGNED`].
    pub signed: bool,
    /// The helper was built with `elevated-writes`. Always false here; an
    /// elevated task can read a protected directory and nothing else.
    pub write_verbs_enabled: bool,
    /// The helper that would be launched, once it has passed every check in
    /// [`crate::elevation::launch`]. `None` whenever `supported` is false — a
    /// path that failed the safety checks is never reported, because showing it
    /// invites "just run it from there".
    pub helper_path: Option<String>,
}

impl ElevationCapabilities {
    /// Elevation is refused, and says why.
    pub fn unsupported(reason: impl Into<String>) -> Self {
        Self {
            supported: false,
            reason: Some(reason.into()),
            signed: BUILD_IS_SIGNED,
            write_verbs_enabled: write_verbs_compiled_in(),
            helper_path: None,
        }
    }

    /// Elevation is available through `helper_path`, which the caller has
    /// already put through [`crate::elevation::launch::check_helper_path`].
    pub fn supported_with(helper_path: impl Into<String>) -> Self {
        Self {
            supported: true,
            reason: None,
            signed: BUILD_IS_SIGNED,
            write_verbs_enabled: write_verbs_compiled_in(),
            helper_path: Some(helper_path.into()),
        }
    }
}

/// The refusal every entry point uses when elevation is not available.
///
/// One code, one message, one place to change — the same shape as
/// [`crate::security::secret_store_unavailable`], and for the same reason: a
/// caller must not be able to tell "unavailable" from "failed" by accident.
pub fn elevation_unavailable(reason: impl Into<String>) -> AppError {
    AppError::new(
        ErrorCategory::Internal,
        "ELEVATION_UNAVAILABLE",
        "Elevated tasks are not available in this build.",
    )
    .with_details(reason)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn an_unsupported_probe_states_a_reason_and_offers_no_path() {
        let caps = ElevationCapabilities::unsupported(NON_WINDOWS_REASON);
        assert!(!caps.supported);
        assert_eq!(caps.reason.as_deref(), Some(NON_WINDOWS_REASON));
        assert_eq!(caps.helper_path, None);
    }

    /// The one claim that must never drift optimistically.
    #[test]
    fn no_capability_set_can_report_itself_as_signed() {
        const { assert!(!BUILD_IS_SIGNED) };
        assert!(!ElevationCapabilities::unsupported("x").signed);
        assert!(!ElevationCapabilities::supported_with("C:\\app\\h.exe").signed);
    }

    /// If this ever fails, the default build has grown a privileged write verb
    /// without the signing work ADR-015 decision 5 gates it on.
    #[test]
    fn a_default_build_reports_no_write_verbs() {
        assert!(!write_verbs_compiled_in());
        assert!(!ElevationCapabilities::supported_with("C:\\app\\h.exe").write_verbs_enabled);
    }

    #[test]
    fn serialises_camel_case_with_reason_always_present() {
        let json = serde_json::to_value(ElevationCapabilities::supported_with("C:\\a\\h.exe"))
            .expect("serialise");
        assert_eq!(json["supported"], true);
        assert_eq!(json["signed"], false);
        assert_eq!(json["writeVerbsEnabled"], false);
        assert_eq!(json["helperPath"], "C:\\a\\h.exe");
        // Present and null, not absent: the frontend types `reason` as
        // `string | null`, matching `capacityBytes` in `locations::volumes`.
        assert_eq!(json["reason"], serde_json::Value::Null);
    }

    #[test]
    fn the_unavailable_refusal_is_one_stable_code() {
        let err = elevation_unavailable(NON_WINDOWS_REASON);
        assert_eq!(err.code, "ELEVATION_UNAVAILABLE");
        assert_eq!(err.category, ErrorCategory::Internal);
        assert_eq!(err.details.as_deref(), Some(NON_WINDOWS_REASON));
    }
}
