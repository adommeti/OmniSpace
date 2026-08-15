//! Deterministic in-memory scanner for macOS/Linux development and tests.

use crate::domain::{
    CancellationToken, FileRecord, ObjectType, ScanErrorRecord, ScanOptions, ScanPhase,
    ScanProgress, ScanTarget,
};

use super::traits::{ScanFailure, ScanOutcome, ScanSink, Scanner};

/// Emits a pre-built list of records and errors in batches of `options.batch_size`.
#[derive(Debug, Clone, Default)]
pub struct MockScanner {
    records: Vec<FileRecord>,
    errors: Vec<ScanErrorRecord>,
}

impl MockScanner {
    pub fn new(records: Vec<FileRecord>, errors: Vec<ScanErrorRecord>) -> Self {
        Self { records, errors }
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
        let mut outcome = ScanOutcome::default();

        for chunk in self.records.chunks(batch_size) {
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
            sink.records(chunk.to_vec()).map_err(ScanFailure::Sink)?;
            sink.progress(ScanProgress {
                phase: ScanPhase::Enumerating,
                files_seen: outcome.files_seen,
                folders_seen: outcome.folders_seen,
                logical_bytes: outcome.logical_bytes,
                allocated_bytes: outcome.allocated_bytes,
                records_committed: outcome.files_seen + outcome.folders_seen,
                errors: 0,
                current_path: chunk.last().map(|r| r.display_path.clone()),
            })
            .map_err(ScanFailure::Sink)?;
        }

        for error in &self.errors {
            outcome.errors += 1;
            sink.error(error.clone()).map_err(ScanFailure::Sink)?;
        }

        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{NodeId, ScanProfile, TargetKind};
    use crate::error::AppError;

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
            .unwrap_or_default();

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
}
