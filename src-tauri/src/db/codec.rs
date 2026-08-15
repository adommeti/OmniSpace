//! Small helpers for storing serde enums as their camelCase JSON string in
//! SQLite TEXT columns, so DB values match the IPC wire format exactly.

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::error::{AppError, AppResult};

pub fn enum_to_text<T: Serialize>(value: &T) -> AppResult<String> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => Ok(s),
        Ok(other) => Err(AppError::internal(
            "ENUM_ENCODING",
            format!("expected a string-encoded enum, got {other}"),
        )),
        Err(e) => Err(AppError::internal("ENUM_ENCODING", e.to_string())),
    }
}

pub fn enum_from_text<T: DeserializeOwned>(text: &str) -> AppResult<T> {
    serde_json::from_value(serde_json::Value::String(text.to_owned())).map_err(|e| {
        AppError::database(
            "ENUM_DECODING",
            format!("unrecognised stored value {text:?}"),
        )
        .with_details(e.to_string())
    })
}

/// SQLite INTEGER is signed 64-bit; scan sizes are `u64` in the domain.
pub fn u64_to_db(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub fn u64_from_db(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::domain::{ScanState, TargetKind};

    #[test]
    fn enums_round_trip_as_camel_case_text() {
        assert_eq!(
            enum_to_text(&ScanState::CompletedWithErrors).unwrap(),
            "completedWithErrors"
        );
        let kind: TargetKind = enum_from_text("uncPath").unwrap();
        assert_eq!(kind, TargetKind::UncPath);
        let err = enum_from_text::<TargetKind>("bogus").unwrap_err();
        assert_eq!(err.code, "ENUM_DECODING");
    }

    #[test]
    fn u64_conversion_saturates() {
        assert_eq!(u64_to_db(u64::MAX), i64::MAX);
        assert_eq!(u64_from_db(-5), 0);
        assert_eq!(u64_from_db(u64_to_db(42)), 42);
    }
}
