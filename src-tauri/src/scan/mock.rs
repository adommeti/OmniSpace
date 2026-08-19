//! Deterministic scanners for macOS/Linux development and tests.
//!
//! * [`MockScanner::new`] replays a pre-built list of records/errors (unit tests).
//! * [`MockScanner::generated`] streams a nested synthetic tree from a
//!   [`FixtureSpec`] without materialising it — the same generator that builds
//!   the 2M-row benchmark database — so multi-million-record scans can be
//!   simulated with flat memory.
//! * [`MockScanner::with_batch_delay`] paces emission so tests can observe a
//!   scan while it is running (partial queries, cancellation mid-flight).
//! * [`MockScanner::with_faults`] injects errors *between* record batches.
//!
//! ## Why the fault seam exists
//!
//! Both sources emit every record first and every error afterwards. That makes
//! the disconnect watchdog (`pipeline::NetworkWatch`) untestable where it
//! matters: a burst of `ERROR_NETNAME_DELETED` appended after enumeration has
//! already finished trips the watchdog when there is nothing left to stop, so
//! "the share went away *mid-scan* and the pipeline truncated a live producer"
//! was never exercised. [`RecordFault`] closes that: a fault fires once a given
//! number of records has been handed to the sink, so the error stream and the
//! record stream interleave the way a real failing share does.
//!
//! This is a test seam living in production code. It changes nothing for
//! callers that do not configure faults, and `MockScanner` itself is only ever
//! constructed by tests, benchmarks and the non-Windows dev factory.

use std::time::Duration;

use crate::domain::{
    FileRecord, ObjectType, ScanControl, ScanErrorRecord, ScanOptions, ScanPhase, ScanProgress,
    ScanTarget,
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

/// An error to emit once `after_records` records have been handed to the sink,
/// i.e. *inside* the record stream rather than after it. See the module docs
/// for why this exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordFault {
    /// Fires at the first batch boundary at or after this many records.
    /// `0` fires before the first batch is emitted.
    pub after_records: u64,
    /// Copies of `error` to emit back to back — a share that goes away
    /// produces the same error against every remaining path, and the watchdog
    /// only reacts to a streak.
    pub repeat: u64,
    pub error: ScanErrorRecord,
}

impl RecordFault {
    pub fn new(after_records: u64, repeat: u64, error: ScanErrorRecord) -> Self {
        Self {
            after_records,
            repeat,
            error,
        }
    }
}

/// Emits records and errors in batches of `options.batch_size`.
#[derive(Debug, Clone)]
pub struct MockScanner {
    source: Source,
    batch_delay: Duration,
    faults: Vec<RecordFault>,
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
            faults: Vec::new(),
        }
    }

    /// Stream a synthetic nested tree described by `spec`.
    pub fn generated(spec: FixtureSpec) -> Self {
        Self {
            source: Source::Generated(spec),
            batch_delay: Duration::ZERO,
            faults: Vec::new(),
        }
    }

    /// Sleep this long before each batch (tests only; keeps a scan observable).
    pub fn with_batch_delay(mut self, delay: Duration) -> Self {
        self.batch_delay = delay;
        self
    }

    /// Interleave errors into the record stream (tests only).
    ///
    /// Faults are fired in `after_records` order regardless of the order given.
    /// They are *not* counted in the returned [`ScanOutcome::errors`] — that
    /// field reports what the source itself produced; injected faults show up
    /// in `PipelineMetrics::errors_written` and in the `scan_errors` table,
    /// which is what the disconnect verdict is built from.
    pub fn with_faults(mut self, mut faults: Vec<RecordFault>) -> Self {
        faults.sort_by_key(|f| f.after_records);
        self.faults = faults;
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

/// Wraps a sink to insert the configured pacing before each batch and to fire
/// any [`RecordFault`] whose threshold the record count has reached. Both
/// sources go through it, so faults interleave the same way for a prebuilt list
/// and for the generator.
struct PacedSink<'a> {
    inner: &'a mut dyn ScanSink,
    delay: Duration,
    /// Ordered by `after_records`; drained as each fires.
    faults: Vec<RecordFault>,
    emitted: u64,
}

impl PacedSink<'_> {
    fn fire_due(&mut self) -> Result<(), crate::error::AppError> {
        while self
            .faults
            .first()
            .is_some_and(|f| f.after_records <= self.emitted)
        {
            let fault = self.faults.remove(0);
            for _ in 0..fault.repeat {
                self.inner.error(fault.error.clone())?;
            }
        }
        Ok(())
    }

    /// Fire whatever is left once the record stream ends, so a threshold set
    /// beyond the record count is a tail fault rather than a silent no-op.
    fn fire_remaining(&mut self) -> Result<(), crate::error::AppError> {
        self.emitted = u64::MAX;
        self.fire_due()
    }
}

impl ScanSink for PacedSink<'_> {
    fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), crate::error::AppError> {
        self.fire_due()?;
        if !self.delay.is_zero() {
            std::thread::sleep(self.delay);
        }
        self.emitted += batch.len() as u64;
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
        control: &ScanControl,
    ) -> Result<ScanOutcome, ScanFailure> {
        let batch_size = options.batch_size.max(1);
        let mut paced = PacedSink {
            inner: sink,
            delay: self.batch_delay,
            faults: self.faults.clone(),
            emitted: 0,
        };
        match &self.source {
            Source::Generated(spec) => {
                let manifest = generate(spec, &mut paced, batch_size, control)?;
                paced.fire_remaining().map_err(ScanFailure::Sink)?;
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
                    if !control.wait_while_paused() {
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
                paced.fire_remaining().map_err(ScanFailure::Sink)?;
                for error in errors {
                    if !control.wait_while_paused() {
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
            .scan(&target(), &options, &mut sink, &ScanControl::new())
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
        let control = ScanControl::new();
        control.cancel();
        let mut sink = Collector::default();
        let result = scanner.scan(&target(), &ScanOptions::default(), &mut sink, &control);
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
            .scan(&target(), &options, &mut a, &ScanControl::new())
            .unwrap();
        let mut b = CollectingSink::default();
        let out_b = MockScanner::generated(spec)
            .scan(&target(), &options, &mut b, &ScanControl::new())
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

    /// Records what arrived and in what order, which is the whole point of the
    /// seam: the old sink could only say "records, then errors".
    #[derive(Default)]
    struct Ordered(Vec<&'static str>);

    impl ScanSink for Ordered {
        fn records(&mut self, _batch: Vec<FileRecord>) -> Result<(), AppError> {
            self.0.push("records");
            Ok(())
        }
        fn error(&mut self, _error: ScanErrorRecord) -> Result<(), AppError> {
            self.0.push("error");
            Ok(())
        }
        fn progress(&mut self, _progress: ScanProgress) -> Result<(), AppError> {
            Ok(())
        }
    }

    fn net_error(i: usize) -> ScanErrorRecord {
        ScanErrorRecord {
            node_id: None,
            path: format!("\\\\fs01\\share\\d{i}"),
            phase: "enumerate".into(),
            // ERROR_NETNAME_DELETED.
            os_code: Some(64),
            message: "The specified network name is no longer available".into(),
        }
    }

    #[test]
    fn faults_land_between_batches_not_after_the_whole_stream() {
        let records: Vec<FileRecord> = (1..=6).map(|id| record(id, ObjectType::File, 1)).collect();
        let scanner = MockScanner::new(records, vec![]).with_faults(vec![
            RecordFault::new(2, 2, net_error(0)),
            RecordFault::new(4, 1, net_error(1)),
        ]);
        let options = ScanOptions {
            batch_size: 2,
            ..ScanOptions::default()
        };
        let mut sink = Ordered::default();
        scanner
            .scan(&target(), &options, &mut sink, &ScanControl::new())
            .unwrap();
        assert_eq!(
            sink.0,
            vec![
                "records", // 0..2
                "error", "error",   // fault at 2
                "records", // 2..4
                "error",   // fault at 4
                "records", // 4..6
            ]
        );
    }

    #[test]
    fn a_fault_at_zero_precedes_every_record() {
        let scanner = MockScanner::new(vec![record(1, ObjectType::File, 1)], vec![])
            .with_faults(vec![RecordFault::new(0, 1, net_error(0))]);
        let mut sink = Ordered::default();
        scanner
            .scan(
                &target(),
                &ScanOptions::default(),
                &mut sink,
                &ScanControl::new(),
            )
            .unwrap();
        assert_eq!(sink.0, vec!["error", "records"]);
    }

    /// A threshold past the end of the stream must still fire, or a test that
    /// mis-sizes it would silently assert nothing.
    #[test]
    fn a_fault_beyond_the_record_count_fires_at_the_end() {
        let scanner = MockScanner::new(vec![record(1, ObjectType::File, 1)], vec![])
            .with_faults(vec![RecordFault::new(9_999, 1, net_error(0))]);
        let mut sink = Ordered::default();
        scanner
            .scan(
                &target(),
                &ScanOptions::default(),
                &mut sink,
                &ScanControl::new(),
            )
            .unwrap();
        assert_eq!(sink.0, vec!["records", "error"]);
    }

    #[test]
    fn faults_also_interleave_into_the_generated_tree() {
        let scanner = MockScanner::generated(FixtureSpec::tiny(3))
            .with_faults(vec![RecordFault::new(50, 3, net_error(0))]);
        let options = ScanOptions {
            batch_size: 25,
            ..ScanOptions::default()
        };
        let mut sink = Ordered::default();
        scanner
            .scan(&target(), &options, &mut sink, &ScanControl::new())
            .unwrap();
        let first_fault = sink.0.iter().position(|e| *e == "error").unwrap();
        let last_records = sink.0.iter().rposition(|e| *e == "records").unwrap();
        assert!(
            first_fault < last_records,
            "the fault must land while the producer is still emitting: {:?}",
            sink.0
        );
    }

    /// The seam must be inert for every caller that does not use it.
    #[test]
    fn without_faults_nothing_changes() {
        let records = vec![
            record(1, ObjectType::Directory, 0),
            record(2, ObjectType::File, 10),
        ];
        let errors = vec![net_error(0)];
        let mut sink = Ordered::default();
        MockScanner::new(records, errors)
            .scan(
                &target(),
                &ScanOptions::default(),
                &mut sink,
                &ScanControl::new(),
            )
            .unwrap();
        assert_eq!(sink.0, vec!["records", "error"]);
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
