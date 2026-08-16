use serde::{Deserialize, Serialize};

/// Lifecycle of a duplicate-detection run (PRD FR-800).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DuplicateRunState {
    Running,
    /// Finished; every candidate was hashed.
    Completed,
    /// Finished, but some candidates could not be read or changed underneath
    /// the run. Groups are still trustworthy; coverage is not complete.
    CompletedWithErrors,
    /// Cancelled by the user. Whatever was confirmed before the stop is kept.
    Cancelled,
    Failed,
}

impl DuplicateRunState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, DuplicateRunState::Running)
    }
}

/// Stage the engine is currently in; drives the progress label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DuplicatePhase {
    /// Stage A: grouping by logical size.
    Candidates,
    /// Stage B: head/tail sampling.
    Fingerprinting,
    /// Stage C: full cryptographic hash.
    Hashing,
    /// Stage D: byte-for-byte comparison.
    Verifying,
    /// Writing confirmed groups.
    Grouping,
}

/// Why a candidate never reached a confirmed group. Recorded, never silently
/// dropped (PRD FR-804 "failed hashes recorded").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DuplicateFailureKind {
    /// Opening the file was denied.
    Inaccessible,
    /// The file is no longer there.
    Missing,
    /// Size or modification time moved between the scan and the hash, or
    /// during the hash itself. Never treated as a match.
    Changed,
    /// The read failed part-way through.
    ReadError,
    /// High-assurance mode only: the bytes differ despite an equal content
    /// hash. The member is dropped from its group rather than trusted.
    VerifyMismatch,
}

/// Live counters for one run. Every field is monotonic within a run so the UI
/// can render them without reconciling out-of-order events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateProgress {
    /// Files that survived stage A.
    pub candidate_files: u64,
    /// Bytes those candidates account for; the denominator for "bytes read".
    pub candidate_bytes: u64,
    /// Candidates that produced a content hash.
    pub hashed_files: u64,
    /// Bytes actually read from disk, including fingerprint samples and any
    /// byte-for-byte verification pass.
    pub bytes_read: u64,
    pub failure_count: u64,
    pub group_count: u64,
    pub duplicate_files: u64,
    /// Bytes that could be recovered if every group kept one member.
    pub redundant_bytes: u64,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn only_running_is_non_terminal() {
        assert!(!DuplicateRunState::Running.is_terminal());
        for state in [
            DuplicateRunState::Completed,
            DuplicateRunState::CompletedWithErrors,
            DuplicateRunState::Cancelled,
            DuplicateRunState::Failed,
        ] {
            assert!(state.is_terminal());
        }
    }

    #[test]
    fn states_serialize_camel_case() {
        let json = serde_json::to_string(&DuplicateRunState::CompletedWithErrors)
            .expect("state serialises");
        assert_eq!(json, "\"completedWithErrors\"");
    }
}
