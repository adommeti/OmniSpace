//! `ScanManager`: registry of concurrent, independently cancellable scan sessions.
//!
//! Phase 00 provides the bounded registry and cancellation plumbing only. Actually
//! running a `Scanner` against a DB writer pipeline lands in the scan phase.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::domain::{CancellationToken, ScanId, ScanState, ScanTarget};
use crate::error::{AppError, AppResult, ErrorCategory};

/// Global limits applied to all scans (ARCHITECTURE.md §7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanManagerConfig {
    /// Maximum scans allowed to run at once.
    pub max_concurrent_scans: usize,
    /// Total worker budget shared across scans.
    pub global_worker_budget: usize,
}

impl Default for ScanManagerConfig {
    fn default() -> Self {
        Self {
            max_concurrent_scans: 4,
            global_worker_budget: 8,
        }
    }
}

/// Bounded, serialisable view of a session for `list_scans` / `get_scan_status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanSessionSnapshot {
    pub scan_id: ScanId,
    pub target: ScanTarget,
    pub state: ScanState,
}

struct ScanSession {
    target: ScanTarget,
    state: ScanState,
    cancellation: CancellationToken,
}

/// Owns every live `ScanSession`. Thread-safe; cheap to share via Tauri state.
pub struct ScanManager {
    config: ScanManagerConfig,
    sessions: Mutex<HashMap<ScanId, ScanSession>>,
}

impl ScanManager {
    pub fn new(config: ScanManagerConfig) -> Self {
        Self {
            config,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn config(&self) -> &ScanManagerConfig {
        &self.config
    }

    /// Register a session in `Queued` state. Returns its cancellation token so
    /// the (future) runner can observe cancellation.
    pub fn register(&self, scan_id: ScanId, target: ScanTarget) -> AppResult<CancellationToken> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let active = sessions.values().filter(|s| !s.state.is_terminal()).count();
        if active >= self.config.max_concurrent_scans {
            return Err(AppError::new(
                ErrorCategory::Operation,
                "SCAN_LIMIT_REACHED",
                format!(
                    "At most {} scans may run concurrently",
                    self.config.max_concurrent_scans
                ),
            )
            .retryable(true));
        }
        if sessions.contains_key(&scan_id) {
            return Err(AppError::validation(
                "SCAN_ALREADY_EXISTS",
                format!("Scan {scan_id} is already registered"),
            ));
        }
        let cancellation = CancellationToken::new();
        sessions.insert(
            scan_id,
            ScanSession {
                target,
                state: ScanState::Queued,
                cancellation: cancellation.clone(),
            },
        );
        Ok(cancellation)
    }

    /// Request cancellation. Idempotent for already-terminal scans.
    pub fn cancel(&self, scan_id: &ScanId) -> AppResult<ScanState> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let session = sessions
            .get_mut(scan_id)
            .ok_or_else(|| Self::not_found(scan_id))?;
        if !session.state.is_terminal() {
            session.cancellation.cancel();
            session.state = ScanState::Cancelling;
        }
        Ok(session.state)
    }

    /// Transition a session's state (used by the runner in a later phase).
    pub fn set_state(&self, scan_id: &ScanId, state: ScanState) -> AppResult<()> {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let session = sessions
            .get_mut(scan_id)
            .ok_or_else(|| Self::not_found(scan_id))?;
        session.state = state;
        Ok(())
    }

    pub fn snapshot(&self, scan_id: &ScanId) -> AppResult<ScanSessionSnapshot> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let session = sessions
            .get(scan_id)
            .ok_or_else(|| Self::not_found(scan_id))?;
        Ok(ScanSessionSnapshot {
            scan_id: scan_id.clone(),
            target: session.target.clone(),
            state: session.state,
        })
    }

    pub fn list(&self) -> Vec<ScanSessionSnapshot> {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out: Vec<_> = sessions
            .iter()
            .map(|(id, s)| ScanSessionSnapshot {
                scan_id: id.clone(),
                target: s.target.clone(),
                state: s.state,
            })
            .collect();
        out.sort_by(|a, b| a.scan_id.cmp(&b.scan_id));
        out
    }

    fn not_found(scan_id: &ScanId) -> AppError {
        AppError::validation("SCAN_NOT_FOUND", format!("Scan {scan_id} not found"))
    }
}

impl Default for ScanManager {
    fn default() -> Self {
        Self::new(ScanManagerConfig::default())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::domain::{ScanProfile, TargetKind};

    fn target(path: &str) -> ScanTarget {
        ScanTarget {
            display_path: path.into(),
            internal_path: path.into(),
            target_kind: TargetKind::LocalFolder,
            scan_profile: ScanProfile::Standard,
        }
    }

    #[test]
    fn register_cancel_and_snapshot() {
        let manager = ScanManager::default();
        let token = manager
            .register(ScanId::new("s1"), target("C:\\a"))
            .unwrap();
        assert!(!token.is_cancelled());
        assert_eq!(
            manager.snapshot(&ScanId::new("s1")).unwrap().state,
            ScanState::Queued
        );

        let state = manager.cancel(&ScanId::new("s1")).unwrap();
        assert_eq!(state, ScanState::Cancelling);
        assert!(token.is_cancelled());
    }

    #[test]
    fn enforces_concurrency_limit_and_duplicate_ids() {
        let manager = ScanManager::new(ScanManagerConfig {
            max_concurrent_scans: 1,
            global_worker_budget: 1,
        });
        manager.register(ScanId::new("a"), target("C:\\a")).unwrap();
        let err = manager
            .register(ScanId::new("b"), target("C:\\b"))
            .unwrap_err();
        assert_eq!(err.code, "SCAN_LIMIT_REACHED");
        assert!(err.retryable);

        manager
            .set_state(&ScanId::new("a"), ScanState::Completed)
            .unwrap();
        let err = manager
            .register(ScanId::new("a"), target("C:\\a"))
            .unwrap_err();
        assert_eq!(err.code, "SCAN_ALREADY_EXISTS");
        manager.register(ScanId::new("b"), target("C:\\b")).unwrap();
        assert_eq!(manager.list().len(), 2);
    }

    #[test]
    fn unknown_scan_is_validation_error() {
        let manager = ScanManager::default();
        let err = manager.cancel(&ScanId::new("nope")).unwrap_err();
        assert_eq!(err.code, "SCAN_NOT_FOUND");
        assert_eq!(err.category, ErrorCategory::Validation);
    }
}
