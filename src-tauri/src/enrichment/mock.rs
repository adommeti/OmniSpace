//! Deterministic enrichment doubles: the default on non-Windows builds (where
//! the mock scanner already emits owner SIDs) and the fixtures for the
//! engine's unit tests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use super::{OwnerEnricher, OwnerLookupError, SidResolver};

/// Scripted owner lookups keyed by display path.
#[derive(Debug, Default)]
pub struct MockOwnerEnricher {
    owners: Mutex<HashMap<String, Result<Option<String>, OwnerLookupError>>>,
    /// Answer for paths not scripted explicitly.
    fallback: Option<String>,
    pub calls: AtomicUsize,
}

impl MockOwnerEnricher {
    /// Every lookup answers `Ok(None)`: rows keep the owner the scanner
    /// stored (the mock scanner fills SIDs itself), nothing is overwritten.
    pub fn passthrough() -> Self {
        Self::default()
    }

    /// Unscripted paths get `fallback`.
    pub fn with_fallback(sid: impl Into<String>) -> Self {
        Self {
            fallback: Some(sid.into()),
            ..Self::default()
        }
    }

    pub fn owner(self, path: &str, sid: &str) -> Self {
        self.owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_string(), Ok(Some(sid.to_string())));
        self
    }

    pub fn fail(self, path: &str, os_code: i32) -> Self {
        self.owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                path.to_string(),
                Err(OwnerLookupError::new(
                    Some(os_code),
                    format!("mock owner failure {os_code}"),
                )),
            );
        self
    }
}

impl OwnerEnricher for MockOwnerEnricher {
    fn owner_sid(&self, display_path: &str) -> Result<Option<String>, OwnerLookupError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let scripted = self
            .owners
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(display_path)
            .cloned();
        match scripted {
            Some(answer) => answer,
            None => Ok(self.fallback.clone()),
        }
    }
}

/// Resolves the fixture SID families used by `fixtures::FixtureSpec`
/// (`S-1-5-21-1-1-1-NNNN` → `MOCK\userNNNN`, `S-1-5-18` → `NT AUTHORITY\SYSTEM`)
/// plus any scripted overrides; everything else is unresolved.
#[derive(Debug, Default)]
pub struct MockSidResolver {
    table: Mutex<HashMap<String, Option<String>>>,
    pub calls: AtomicUsize,
}

impl MockSidResolver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn resolved(self, sid: &str, account: &str) -> Self {
        self.table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(sid.to_string(), Some(account.to_string()));
        self
    }

    pub fn unresolved(self, sid: &str) -> Self {
        self.table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(sid.to_string(), None);
        self
    }
}

impl SidResolver for MockSidResolver {
    fn resolve(&self, sid: &str) -> Result<Option<String>, OwnerLookupError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if let Some(answer) = self
            .table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(sid)
        {
            return Ok(answer.clone());
        }
        if sid == "S-1-5-18" {
            return Ok(Some("NT AUTHORITY\\SYSTEM".to_string()));
        }
        if let Some(rid) = sid.strip_prefix("S-1-5-21-1-1-1-") {
            if rid.chars().all(|c| c.is_ascii_digit()) {
                return Ok(Some(format!("MOCK\\user{rid}")));
            }
        }
        Ok(None)
    }
}
