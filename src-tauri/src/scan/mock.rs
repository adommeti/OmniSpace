//! Deterministic scanners for macOS/Linux development and tests.
//!
//! * [`MockScanner::new`] replays a pre-built list of records/errors (unit tests).
//! * [`MockScanner::generated`] streams a nested synthetic tree from a
//!   [`FixtureSpec`] without materialising it — the same generator that builds
//!   the 2M-row benchmark database — so multi-million-record scans can be
//!   simulated with flat memory.
//! * [`MockScanner::with_batch_delay`] paces emission so tests can observe a
//!   scan while it is running (partial queries, cancellation mid-flight).

use std::time::Duration;

use crate::domain::{
    CancellationToken, FileRecord, ObjectType, ScanErrorRecord, ScanOptions, ScanPhase,
    ScanProgress, ScanTarget,
};
use crate::fixtures::{generate, FixtureSpec};

use super::traits::{ScanFailure, ScanOutcome, ScanSink, Scanner};

#[derive(Debug, Clone)]
enum Source {
    Prebuilt {
        records: Vec<FileRecord>,
        errors: Vec<ScanErrorRecord>,
    },
    Generated(FixtureSpec),
}

/// Emits records and errors in batches of `options.batch_size`.
#[derive(Debug, Clone)]
pub struct MockScanner {
    source: Source,
    batch_delay: Duration,
}

impl Default for MockScanner {
    fn default() -> Self {
        Self::new(Vec::new(), Vec::new())
    }
}

impl MockScanner {
    pub fn new(records: Vec<FileRecord>, errors: Vec<ScanErrorRecord>) -> Self {
        Self {
            source: Source::Prebuilt { records, errors },
            batch_delay: Duration::ZERO,
        }
    }

    /// Stream a synthetic nested tree described by `spec`.
    pub fn generated(spec: FixtureSpec) -> Self {
        Self {
            source: Source::Generated(spec),
            batch_delay: Duration::ZERO,
        }
    }

    /// Sleep this long before each batch (tests only; keeps a scan observable).
    pub fn with_batch_delay(mut self, delay: Duration) -> Self {
        self.batch_delay = delay;
        self
    }

    /// Deterministic seed for a target path so repeated dev scans of the same
    /// location produce the same tree.
    pub fn seed_for_path(path: &str) -> u64 {
        // FNV-1a 64-bit.
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in path.to_lowercase().bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }
}

/// Wraps a sink to insert the configured pacing before each batch.
struct PacedSink<'a> {
    inner: &'a mut dyn ScanSink,
    delay: Duration,
}

impl ScanSink for PacedSink<'_> {
    fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), crate::error::AppError> {
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.inner.records(batch)
    }
    fn error(&mut self, error: ScanErrorRecord) -> Result<(), crate::error::AppError> {
        self.inner.error(error)
    }
    fn progress(&mut self, progress: ScanProgress) -> Result<(), crate::error::AppError> {
        self.inner.progress(progress)
    }
}

impl Scanner for MockScanner {
    fn scan(
        &self,
        _target: &ScanTarget,
        options: &ScanOptions,
        sink: &mut dyn ScanSink,
        cancellation: &CancellationToken,
    ) -> Result<ScanOutcome, ScanFailure> {
        let batch_size = options.batch_size.max(1);
        let mut paced = PacedSink {
            inner: sink,
            delay: self.batch_delay,
        };
        match &self.source {
            Source::Generated(spec) => {
                let manifest = generate(spec, &mut paced, batch_size, cancellation)?;
                Ok(ScanOutcome {
                    files_seen: manifest.file_count,
                    folders_seen: manifest.folder_count,
                    logical_bytes: manifest.logical_bytes,
                    allocated_bytes: manifest.allocated_bytes_known,
                    errors: manifest.error_count,
                })
            }
            Source::Prebuilt { records, errors } => {
                let mut outcome = ScanOutcome::default();
                for chunk in records.chunks(batch_size) {
                    if cancellation.is_cancelled() {
                        return Err(ScanFailure::Cancelled);
                    }
                    for record in chunk {
                        match record.object_type {
                            ObjectType::Directory => outcome.folders_seen += 1,
                            _ => outcome.files_seen += 1,
                        }
                        outcome.logical_bytes += record.logical_size;
                        outcome.allocated_bytes += record.allocated_size.unwrap_or(0);
                    }
                    paced.records(chunk.to_vec()).map_err(ScanFailure::Sink)?;
                    paced
                        .progress(ScanProgress {
                            phase: ScanPhase::Enumerating,
                            files_seen: outcome.files_seen,
                            folders_seen: outcome.folders_seen,
                            logical_bytes: outcome.logical_bytes,
                            allocated_bytes: outcome.allocated_bytes,
                            records_committed: outcome.files_seen + outcome.folders_seen,
                            errors: 0,
                            enriched_nodes: 0,
                            current_path: chunk.last().map(|r| r.display_path.clone()),
                        })
                        .map_err(ScanFailure::Sink)?;
                }
                for error in errors {
                    if cancellation.is_cancelled() {
                        return Err(ScanFailure::Cancelled);
                    }
                    outcome.errors += 1;
                    paced.error(error.clone()).map_err(ScanFailure::Sink)?;
                }
                Ok(outcome)
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::domain::{NodeId, ScanProfile, TargetKind};
    use crate::error::AppError;
    use crate::fixtures::CollectingSink;

    #[derive(Default)]
    struct Collector {
        batches: Vec<usize>,
        errors: Vec<ScanErrorRecord>,
        progress: Vec<ScanProgress>,
    }

    impl ScanSink for Collector {
        fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), AppError> {
            self.batches.push(batch.len());
            Ok(())
        }
        fn error(&mut self, error: ScanErrorRecord) -> Result<(), AppError> {
            self.errors.push(error);
            Ok(())
        }
        fn progress(&mut self, progress: ScanProgress) -> Result<(), AppError> {
            self.progress.push(progress);
            Ok(())
        }
    }

    fn record(id: i64, ty: ObjectType, size: u64) -> FileRecord {
        FileRecord {
            node_id: NodeId(id),
            parent_id: if id == 1 { None } else { Some(NodeId(1)) },
            depth: if id == 1 { 0 } else { 1 },
            name: format!("n{id}"),
            display_path: format!("C:\\root\\n{id}"),
            object_type: ty,
            logical_size: size,
            allocated_size: None,
            created_at: None,
            modified_at: None,
            attributes: None,
            reparse_tag: None,
            owner_sid: None,
            file_identity: None,
            hard_link_count: None,
        }
    }

    fn target() -> ScanTarget {
        ScanTarget {
            display_path: "C:\\root".into(),
            internal_path: "\\\\?\\C:\\root".into(),
            target_kind: TargetKind::LocalFolder,
            scan_profile: ScanProfile::Standard,
        }
    }

    #[test]
    fn emits_batches_and_preserves_errors() {
        let records = vec![
            record(1, ObjectType::Directory, 0),
            record(2, ObjectType::File, 10),
            record(3, ObjectType::File, 20),
        ];
        let errors = vec![ScanErrorRecord {
            node_id: None,
            path: "C:\\root\\denied".into(),
            phase: "enumerate".into(),
            os_code: Some(5),
            message: "Access is denied".into(),
        }];
        let scanner = MockScanner::new(records, errors);
        let options = ScanOptions {
            batch_size: 2,
            ..ScanOptions::default()
        };
        let mut sink = Collector::default();
        let outcome = scanner
            .scan(&target(), &options, &mut sink, &CancellationToken::new())
            .unwrap();

        assert_eq!(sink.batches, vec![2, 1]);
        assert_eq!(sink.progress.len(), 2);
        assert_eq!(sink.errors.len(), 1);
        assert_eq!(outcome.files_seen, 2);
        assert_eq!(outcome.folders_seen, 1);
        assert_eq!(outcome.logical_bytes, 30);
        assert_eq!(outcome.errors, 1);
    }

    #[test]
    fn honours_cancellation() {
        let scanner = MockScanner::new(vec![record(1, ObjectType::File, 1)], vec![]);
        let token = CancellationToken::new();
        token.cancel();
        let mut sink = Collector::default();
        let result = scanner.scan(&target(), &ScanOptions::default(), &mut sink, &token);
        assert_eq!(result, Err(ScanFailure::Cancelled));
        assert!(sink.batches.is_empty());
    }

    #[test]
    fn generated_tree_is_nested_and_deterministic() {
        let spec = FixtureSpec::tiny(11);
        let scanner = MockScanner::generated(spec.clone());
        let options = ScanOptions {
            batch_size: 50,
            ..ScanOptions::default()
        };
        let mut a = CollectingSink::default();
        let out_a = scanner
            .scan(&target(), &options, &mut a, &CancellationToken::new())
            .unwrap();
        let mut b = CollectingSink::default();
        let out_b = MockScanner::generated(spec)
            .scan(&target(), &options, &mut b, &CancellationToken::new())
            .unwrap();
        assert_eq!(a.records, b.records);
        assert_eq!(out_a, out_b);
        assert!(a.records.iter().any(|r| r.depth >= 2), "tree is nested");
        assert!(!a.errors.is_empty(), "error stream is populated");
        assert_eq!(
            out_a.files_seen + out_a.folders_seen,
            a.records.len() as u64
        );
    }

    #[test]
    fn seed_is_stable_and_case_insensitive() {
        assert_eq!(
            MockScanner::seed_for_path("D:\\Data"),
            MockScanner::seed_for_path("d:\\data")
        );
        assert_ne!(
            MockScanner::seed_for_path("D:\\Data"),
            MockScanner::seed_for_path("E:\\Data")
        );
    }
}
