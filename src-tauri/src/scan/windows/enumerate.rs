//! Bounded, cancellation-aware directory walker (ARCHITECTURE.md §5, §6).
//!
//! Shape:
//!
//! ```text
//!   [worker 1..N]  --pop--> LIFO frontier of pending directories (Mutex+Condvar)
//!        |                     ^ push subdirectories as they are discovered
//!        | FindFirstFileEx / FindNextFile via DirectoryLister
//!        v
//!   bounded sync_channel<WorkerMsg>  (backpressure)
//!        |
//!        v
//!   scan thread: batches records to `options.batch_size`, forwards errors,
//!                emits progress, owns the `&mut dyn ScanSink`.
//! ```
//!
//! Memory: the frontier holds directory *paths* only (LIFO keeps it near
//! `depth × fan-out`, not the whole tree); records live in per-worker chunks
//! (`chunk_records`) plus at most `channel_capacity` chunks in flight plus one
//! partial batch on the scan thread. Nothing retains the enumerated tree.
//!
//! That `sync_channel` is the *first* of the two bounded queues between a
//! directory listing and SQLite; the pipeline's writer channel is the second
//! (ARCHITECTURE.md §6). Only the second used to be measured, so the reported
//! `peak_queue_depth` described about half of the records actually resident.
//! This one now publishes into the [`ScannerQueueGauge`] the pipeline installs,
//! in its own unit (chunks), so both bounds are visible and
//! `PipelineMetrics::records_in_flight_bound` can convert them to records.
//!
//! Errors: an inaccessible directory yields its own record (it was seen in
//! the parent listing) plus a `ScanErrorRecord` with the Win32 code, and the
//! walk continues. Only an unopenable *root* fails the scan
//! (`ScanFailure::RootInaccessible`).

use std::collections::HashSet;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SendError, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;

use crate::domain::{
    FileRecord, NodeId, ObjectType, ScanControl, ScanErrorRecord, ScanOptions, ScanPhase,
    ScanProgress, ScanTarget,
};
use crate::error::{AppError, ErrorCategory};
use crate::scan::pipeline::{scanner_queue_gauge, ScannerQueueGauge};
use crate::scan::traits::{ScanFailure, ScanOutcome, ScanSink, Scanner};

use super::exclude::Exclusions;
use super::lister::{DirectoryLister, FileInfoRequest, OsError};
use super::metadata::{filetime_to_unix_ms, RawEntry, FILE_ATTRIBUTE_DIRECTORY};
use super::path::{is_same_or_ancestor, join_display, WinPath};
use super::reparse::may_descend;

/// Error-record phase names (stored in `scan_errors.phase`).
pub const PHASE_ENUMERATE: &str = "enumerate";
pub const PHASE_REPARSE: &str = "reparse";
/// Per-file handle metadata (allocated size / identity) could not be read;
/// the record is kept with those fields `None`.
pub const PHASE_METADATA: &str = "metadata";

/// Explicit bounds for the walker. All memory-relevant knobs are named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnumeratorConfig {
    /// Records a worker accumulates before handing a chunk to the scan thread.
    pub chunk_records: usize,
    /// Chunks that may be in flight between workers and the scan thread.
    pub channel_capacity: usize,
    /// Hard ceiling on listing threads regardless of `ScanOptions::worker_budget`.
    pub max_workers: usize,
    /// Directories nested deeper than this are recorded but not descended
    /// (defensive bound against pathological trees / follow loops).
    pub max_depth: u32,
    /// Cancellation is polled at least every this many entries of one listing.
    pub cancel_check_interval: usize,
}

impl Default for EnumeratorConfig {
    fn default() -> Self {
        Self {
            chunk_records: 256,
            channel_capacity: 16,
            max_workers: 32,
            max_depth: 2_048,
            cancel_check_interval: 512,
        }
    }
}

/// Production Windows scanner, generic over the listing seam so the walker
/// is testable everywhere. On Windows use [`WindowsDirectoryScanner::new`]
/// (see `mod.rs`); tests use `with_lister`.
pub struct WindowsDirectoryScanner<L: DirectoryLister + 'static> {
    lister: Arc<L>,
    config: EnumeratorConfig,
}

impl<L: DirectoryLister + 'static> std::fmt::Debug for WindowsDirectoryScanner<L> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsDirectoryScanner")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl<L: DirectoryLister + 'static> WindowsDirectoryScanner<L> {
    pub fn with_lister(lister: Arc<L>, config: EnumeratorConfig) -> Self {
        Self { lister, config }
    }

    pub fn config(&self) -> &EnumeratorConfig {
        &self.config
    }
}

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

struct DirJob {
    path: WinPath,
    display: String,
    /// Case-folded physical path used for cycle / double-count guards.
    real_key: String,
    id: i64,
    depth: u32,
    is_root: bool,
}

enum WorkerMsg {
    Records(Vec<FileRecord>),
    Error(ScanErrorRecord),
    RootFailed(OsError),
}

struct Frontier {
    jobs: Vec<DirJob>,
    active: usize,
    stopped: bool,
}

struct Shared<L> {
    lister: Arc<L>,
    config: EnumeratorConfig,
    options: ScanOptions,
    exclusions: Exclusions,
    control: ScanControl,
    frontier: Mutex<Frontier>,
    changed: Condvar,
    next_id: AtomicI64,
    /// Physical keys already scheduled for enumeration via a followed link.
    ///
    /// Bounded by the number of directory reparse points actually descended
    /// into (one entry each), never by file count (issue #49). It lives for
    /// the whole scan on purpose: it is a correctness guard, not a cache. A
    /// second link to a target whose subtree already finished must still be
    /// refused, otherwise that subtree is emitted twice; so nothing may be
    /// evicted from it before `scan()` returns. A link is also refused when
    /// its target lies inside, or contains, a target already recorded here
    /// (issue #87).
    followed: Mutex<HashSet<String>>,
    root_key: String,
    /// Which handle-based fields the profile asked for (`none` ⇒ no per-file
    /// handle is ever opened — the Quick profile).
    info_request: FileInfoRequest,
}

impl<L> Shared<L> {
    fn stop(&self) {
        self.frontier
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stopped = true;
        self.changed.notify_all();
    }

    fn push_job(&self, job: DirJob) {
        let mut f = self.frontier.lock().unwrap_or_else(PoisonError::into_inner);
        if !f.stopped {
            f.jobs.push(job);
        }
        drop(f);
        self.changed.notify_one();
    }

    /// Wait for a job. `None` when the walk is finished or stopped.
    fn take_job(&self) -> Option<DirJob> {
        let mut f = self.frontier.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if f.stopped {
                return None;
            }
            if let Some(job) = f.jobs.pop() {
                f.active += 1;
                return Some(job);
            }
            if f.active == 0 {
                self.changed.notify_all();
                return None;
            }
            f = self.changed.wait(f).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn finish_job(&self) {
        let mut f = self.frontier.lock().unwrap_or_else(PoisonError::into_inner);
        f.active = f.active.saturating_sub(1);
        if f.active == 0 && f.jobs.is_empty() {
            self.changed.notify_all();
        }
    }

    fn alloc_id(&self) -> i64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }
}

/// Worker-side reason to stop early.
enum Stop {
    Cancelled,
    /// Scan thread went away (sink failed) — nothing more can be delivered.
    Disconnected,
}

impl From<SendError<WorkerMsg>> for Stop {
    fn from(_: SendError<WorkerMsg>) -> Self {
        Stop::Disconnected
    }
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

struct Worker<'a, L: DirectoryLister> {
    shared: &'a Shared<L>,
    tx: SyncSender<WorkerMsg>,
    gauge: Arc<ScannerQueueGauge>,
    buffer: Vec<FileRecord>,
}

impl<L: DirectoryLister> Worker<'_, L> {
    /// Every handover to the collector goes through here so the queue's
    /// occupancy and its backpressure are counted. `try_send` first, exactly
    /// like the pipeline's `ChannelSink`: the blocking `send` that follows is
    /// what a "wait" means.
    fn send(&self, message: WorkerMsg) -> Result<(), Stop> {
        self.gauge.enqueuing();
        let result = match self.tx.try_send(message) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(message)) => {
                self.gauge.waited();
                self.tx.send(message).map_err(Stop::from)
            }
            Err(TrySendError::Disconnected(_)) => Err(Stop::Disconnected),
        };
        if result.is_err() {
            // Never handed over, so it never occupied a slot.
            self.gauge.dequeued();
        }
        result
    }

    fn run(mut self) -> Result<(), Stop> {
        loop {
            // Job boundary: every directory handle is closed here, so this is
            // the only safe place to park a paused scan (an idle SMB handle
            // can be dropped by the server).
            if !self.shared.control.wait_while_paused() {
                return Err(Stop::Cancelled);
            }
            let Some(job) = self.shared.take_job() else {
                return Ok(());
            };
            let result = self.process(job);
            self.shared.finish_job();
            result?;
        }
    }

    fn flush(&mut self) -> Result<(), Stop> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(
            &mut self.buffer,
            Vec::with_capacity(self.shared.config.chunk_records),
        );
        self.send(WorkerMsg::Records(chunk))
    }

    fn push_record(&mut self, record: FileRecord) -> Result<(), Stop> {
        self.buffer.push(record);
        if self.buffer.len() >= self.shared.config.chunk_records {
            self.flush()?;
        }
        Ok(())
    }

    fn send_error(
        &mut self,
        node_id: Option<i64>,
        path: &str,
        phase: &str,
        err: &OsError,
    ) -> Result<(), Stop> {
        // Keep ordering sane: records seen so far go first.
        self.flush()?;
        self.send(WorkerMsg::Error(ScanErrorRecord {
            node_id: node_id.map(NodeId),
            path: path.to_string(),
            phase: phase.to_string(),
            os_code: err.os_code_i32(),
            message: err.message.clone(),
        }))
    }

    fn check_cancelled(&self) -> Result<(), Stop> {
        if self.shared.control.is_cancelled() {
            Err(Stop::Cancelled)
        } else {
            Ok(())
        }
    }

    fn process(&mut self, job: DirJob) -> Result<(), Stop> {
        self.check_cancelled()?;
        let shared = self.shared;

        // Open first: for the root, failure here is fatal; for any other
        // directory it is a preserved, non-fatal error.
        let mut iter = match shared.lister.open_dir(&job.path) {
            Ok(iter) => iter,
            Err(err) => {
                if job.is_root {
                    self.send(WorkerMsg::RootFailed(err))?;
                } else {
                    self.send_error(Some(job.id), &job.display, PHASE_ENUMERATE, &err)?;
                }
                return Ok(());
            }
        };

        if job.is_root {
            // Root never appears in a parent listing: stat it for
            // attributes/timestamps; a stat failure is not fatal.
            let stat = shared.lister.stat(&job.path).ok();
            let mut root = FileRecord {
                node_id: NodeId(job.id),
                parent_id: None,
                depth: 0,
                name: job.display.clone(),
                display_path: job.display.clone(),
                object_type: ObjectType::Directory,
                logical_size: 0,
                allocated_size: None,
                created_at: None,
                modified_at: None,
                attributes: Some(FILE_ATTRIBUTE_DIRECTORY),
                reparse_tag: None,
                owner_sid: None,
                file_identity: None,
                hard_link_count: None,
            };
            if let Some(s) = stat {
                root.attributes = Some(s.attributes | FILE_ATTRIBUTE_DIRECTORY);
                root.created_at = filetime_to_unix_ms(s.created_filetime);
                root.modified_at = filetime_to_unix_ms(s.modified_filetime);
                root.reparse_tag = s.reparse_tag();
            }
            self.push_record(root)?;
        }

        let child_depth = job.depth.saturating_add(1);
        let mut seen_in_dir = 0usize;
        loop {
            seen_in_dir += 1;
            if seen_in_dir.is_multiple_of(shared.config.cancel_check_interval) {
                self.check_cancelled()?;
            }
            let entry = match iter.next_entry() {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(err) => {
                    // Listing broke part-way (network drop, handle invalidated…).
                    self.send_error(Some(job.id), &job.display, PHASE_ENUMERATE, &err)?;
                    break;
                }
            };
            if entry.is_dot_entry() {
                continue;
            }
            let display = join_display(&job.display, &entry.name);
            if shared.exclusions.is_excluded(&entry.name, &display) {
                continue;
            }
            let id = shared.alloc_id();
            let object_type = entry.object_type();
            let mut record = FileRecord {
                node_id: NodeId(id),
                parent_id: Some(NodeId(job.id)),
                depth: child_depth,
                name: entry.name.clone(),
                display_path: display.clone(),
                object_type,
                logical_size: if entry.is_directory() { 0 } else { entry.size },
                allocated_size: None,
                created_at: filetime_to_unix_ms(entry.created_filetime),
                modified_at: filetime_to_unix_ms(entry.modified_filetime),
                attributes: Some(entry.attributes),
                reparse_tag: if shared.options.collect_reparse_metadata {
                    entry.reparse_tag()
                } else {
                    None
                },
                owner_sid: None,
                file_identity: None,
                hard_link_count: None,
            };
            // Handle-based metadata for plain files only: a directory has no
            // meaningful allocation here (its rollup is computed at finalize)
            // and a link's own metadata would describe the link, not data.
            if object_type == ObjectType::File && shared.info_request.any() {
                let path = job.path.join(&entry.name_wide);
                match shared.lister.file_info(&path, shared.info_request) {
                    Ok(info) => {
                        record.allocated_size = info.allocated_size;
                        record.hard_link_count = info.hard_link_count;
                        record.file_identity = info.identity.map(|i| i.to_bytes());
                    }
                    Err(err) => {
                        // Fields stay `None` ("unavailable"); the failure is
                        // preserved against the file's own record.
                        self.send_error(Some(id), &display, PHASE_METADATA, &err)?;
                    }
                }
            }
            self.push_record(record)?;

            if entry.is_directory() {
                self.schedule_child(&job, &entry, id, display, child_depth)?;
            }
        }
        drop(iter);
        self.flush()
    }

    fn schedule_child(
        &mut self,
        parent: &DirJob,
        entry: &RawEntry,
        id: i64,
        display: String,
        depth: u32,
    ) -> Result<(), Stop> {
        let shared = self.shared;
        let child_path = parent.path.join(&entry.name_wide);

        if depth > shared.config.max_depth {
            let err = OsError::other(format!(
                "Directory nesting exceeds the configured limit ({}); not descended",
                shared.config.max_depth
            ));
            return self.send_error(Some(id), &display, PHASE_ENUMERATE, &err);
        }

        let Some(kind) = entry.reparse_kind() else {
            shared.push_job(DirJob {
                path: child_path,
                real_key: format!("{}\\{}", parent.real_key, entry.name.to_lowercase()),
                display,
                id,
                depth,
                is_root: false,
            });
            return Ok(());
        };

        // Directory reparse point.
        if !may_descend(shared.options.reparse_policy, kind) {
            return Ok(()); // recorded as ReparsePoint, never followed (default)
        }
        let target = match shared.lister.final_path(&child_path) {
            Ok(target) => target,
            Err(err) => {
                let err = OsError {
                    code: err.code,
                    message: format!(
                        "{} target could not be resolved; not followed: {}",
                        kind.label(),
                        err.message
                    ),
                };
                return self.send_error(Some(id), &display, PHASE_REPARSE, &err);
            }
        };
        let key = target.cycle_key();
        if is_same_or_ancestor(&key, &parent.real_key) {
            let err = OsError::other(format!(
                "{} points at an ancestor of itself; not followed (cycle)",
                kind.label()
            ));
            return self.send_error(Some(id), &display, PHASE_REPARSE, &err);
        }
        if is_same_or_ancestor(&shared.root_key, &key) {
            let err = OsError::other(format!(
                "{} target lies inside the scan root and is enumerated there; not followed",
                kind.label()
            ));
            return self.send_error(Some(id), &display, PHASE_REPARSE, &err);
        }
        let overlaps = {
            let mut followed = shared
                .followed
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let overlaps = followed
                .iter()
                .any(|seen| is_same_or_ancestor(seen, &key) || is_same_or_ancestor(&key, seen));
            if !overlaps {
                followed.insert(key.clone());
            }
            overlaps
        };
        if overlaps {
            let err = OsError::other(format!(
                "{} target already enumerated through another link; not followed",
                kind.label()
            ));
            return self.send_error(Some(id), &display, PHASE_REPARSE, &err);
        }
        shared.push_job(DirJob {
            path: child_path,
            real_key: key,
            display,
            id,
            depth,
            is_root: false,
        });
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Scan thread (owner of the sink)
// ---------------------------------------------------------------------------

struct Collector<'a> {
    sink: &'a mut dyn ScanSink,
    batch_size: usize,
    batch: Vec<FileRecord>,
    outcome: ScanOutcome,
    current_path: Option<String>,
}

impl Collector<'_> {
    fn absorb(&mut self, records: Vec<FileRecord>) -> Result<(), AppError> {
        for r in records {
            match r.object_type {
                ObjectType::Directory => self.outcome.folders_seen += 1,
                _ => {
                    self.outcome.files_seen += 1;
                    self.outcome.logical_bytes =
                        self.outcome.logical_bytes.saturating_add(r.logical_size);
                    if let Some(a) = r.allocated_size {
                        self.outcome.allocated_bytes =
                            self.outcome.allocated_bytes.saturating_add(a);
                    }
                }
            }
            if r.object_type == ObjectType::Directory {
                self.current_path = Some(r.display_path.clone());
            }
            self.batch.push(r);
            if self.batch.len() >= self.batch_size {
                self.flush()?;
            }
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), AppError> {
        if self.batch.is_empty() {
            return Ok(());
        }
        let batch = std::mem::replace(&mut self.batch, Vec::with_capacity(self.batch_size));
        self.sink.records(batch)?;
        self.progress()
    }

    fn progress(&mut self) -> Result<(), AppError> {
        self.sink.progress(ScanProgress {
            phase: ScanPhase::Enumerating,
            files_seen: self.outcome.files_seen,
            folders_seen: self.outcome.folders_seen,
            logical_bytes: self.outcome.logical_bytes,
            allocated_bytes: self.outcome.allocated_bytes,
            records_committed: 0,
            errors: self.outcome.errors,
            enriched_nodes: 0,
            current_path: self.current_path.clone(),
        })
    }
}

fn root_failure(target: &ScanTarget, err: OsError) -> AppError {
    let category = err
        .os_code_i32()
        .map_or(ErrorCategory::Filesystem, ErrorCategory::for_os_code);
    let mut app = AppError::new(
        category,
        "SCAN_ROOT_INACCESSIBLE",
        format!("Cannot open {}: {}", target.display_path, err.message),
    )
    .with_path(target.display_path.clone())
    .retryable(matches!(category, ErrorCategory::Network));
    if let Some(code) = err.os_code_i32() {
        app = app.with_os_code(code);
    }
    app
}

impl<L: DirectoryLister + 'static> Scanner for WindowsDirectoryScanner<L> {
    fn scan(
        &self,
        target: &ScanTarget,
        options: &ScanOptions,
        sink: &mut dyn ScanSink,
        control: &ScanControl,
    ) -> Result<ScanOutcome, ScanFailure> {
        if control.is_cancelled() {
            return Err(ScanFailure::Cancelled);
        }
        let root_path = WinPath::from_internal(&target.internal_path);
        let root_key = self
            .lister
            .final_path(&root_path)
            .map(|p| p.cycle_key())
            .unwrap_or_else(|_| root_path.cycle_key());
        let workers = options
            .worker_budget
            .clamp(1, self.config.max_workers.max(1));

        let shared = Arc::new(Shared {
            lister: Arc::clone(&self.lister),
            config: self.config,
            options: options.clone(),
            exclusions: Exclusions::new(&options.exclusions),
            control: control.clone(),
            frontier: Mutex::new(Frontier {
                jobs: vec![DirJob {
                    path: root_path,
                    display: target.display_path.clone(),
                    real_key: root_key.clone(),
                    id: 1,
                    depth: 0,
                    is_root: true,
                }],
                active: 0,
                stopped: false,
            }),
            changed: Condvar::new(),
            // Starts at 2 (the root is 1) and grows by one per node. Stays far
            // below `elevation::graft::ELEVATED_NODE_ID_BASE` (2^62): reaching
            // it would take ~4.6e18 nodes, so the two id spaces cannot collide.
            next_id: AtomicI64::new(2),
            followed: Mutex::new(HashSet::new()),
            root_key,
            info_request: FileInfoRequest {
                allocated_size: options.collect_allocated_size,
                identity: options.collect_file_identity,
            },
        });

        let capacity = self.config.channel_capacity.max(1);
        let (tx, rx): (SyncSender<WorkerMsg>, Receiver<WorkerMsg>) = sync_channel(capacity);
        // Publish this queue's bounds into the gauge the pipeline installed on
        // this thread, so the reported records-in-flight covers both queues and
        // not just the writer channel. Nobody installed one (a direct caller,
        // a unit test) — then the walker measures itself into a private gauge
        // and the numbers are simply not collected.
        let gauge = scanner_queue_gauge().unwrap_or_default();
        gauge.describe(capacity, self.config.chunk_records.max(1), workers);
        let mut handles = Vec::with_capacity(workers);
        for n in 0..workers {
            let shared = Arc::clone(&shared);
            let tx = tx.clone();
            let gauge = Arc::clone(&gauge);
            let handle = thread::Builder::new()
                .name(format!("omnispace-enum-{n}"))
                .spawn(move || {
                    let worker = Worker {
                        shared: &shared,
                        tx,
                        gauge,
                        buffer: Vec::with_capacity(shared.config.chunk_records),
                    };
                    let result = worker.run();
                    if result.is_err() {
                        shared.stop();
                    }
                    result
                })
                .map_err(|e| {
                    ScanFailure::Internal(
                        AppError::internal(
                            "SCAN_WORKER_SPAWN",
                            "Could not start enumeration worker",
                        )
                        .with_details(e.to_string()),
                    )
                })?;
            handles.push(handle);
        }
        drop(tx);

        let mut collector = Collector {
            sink,
            batch_size: options.batch_size.max(1),
            batch: Vec::with_capacity(options.batch_size.max(1)),
            outcome: ScanOutcome::default(),
            current_path: None,
        };
        let mut root_error: Option<OsError> = None;
        let mut sink_error: Option<AppError> = None;

        for msg in rx.iter() {
            gauge.dequeued();
            let result = match msg {
                WorkerMsg::Records(records) => collector.absorb(records),
                WorkerMsg::Error(err) => {
                    collector.outcome.errors += 1;
                    collector.sink.error(err)
                }
                WorkerMsg::RootFailed(err) => {
                    root_error = Some(err);
                    Ok(())
                }
            };
            if let Err(err) = result {
                sink_error = Some(err);
                shared.stop();
                break;
            }
        }
        // Dropping the receiver unblocks any worker still waiting to send.
        drop(rx);

        let mut panicked = false;
        for handle in handles {
            if handle.join().is_err() {
                panicked = true;
            }
        }

        if let Some(err) = sink_error {
            return Err(ScanFailure::Sink(err));
        }
        // Persist whatever was discovered, even on cancellation.
        collector.flush().map_err(ScanFailure::Sink)?;
        collector.progress().map_err(ScanFailure::Sink)?;

        if let Some(err) = root_error {
            return Err(ScanFailure::RootInaccessible(root_failure(target, err)));
        }
        if control.is_cancelled() {
            return Err(ScanFailure::Cancelled);
        }
        if panicked {
            return Err(ScanFailure::Internal(AppError::internal(
                "SCAN_WORKER_PANIC",
                "An enumeration worker panicked",
            )));
        }
        Ok(collector.outcome)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::*;
    use crate::domain::{ReparsePolicy, ScanProfile, TargetKind};
    use crate::fixtures::CollectingSink;
    use crate::scan::windows::fake::{raw, FakeFs, ACCESS_DENIED, BAD_NETPATH, PATH_NOT_FOUND};
    use crate::scan::windows::metadata::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT};
    use crate::scan::windows::reparse::{
        IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK, IO_REPARSE_TAG_WOF,
    };

    const ROOT: &str = "D:\\Data";

    fn target(display: &str) -> ScanTarget {
        ScanTarget {
            display_path: display.to_string(),
            internal_path: crate::scan::api::internal_path_for(display),
            target_kind: TargetKind::LocalFolder,
            scan_profile: ScanProfile::Standard,
        }
    }

    fn options(workers: usize) -> ScanOptions {
        ScanOptions {
            worker_budget: workers,
            batch_size: 50,
            ..ScanOptions::default()
        }
    }

    fn run(
        fs: &Arc<FakeFs>,
        display: &str,
        options: &ScanOptions,
        config: EnumeratorConfig,
    ) -> (Result<ScanOutcome, ScanFailure>, CollectingSink) {
        let scanner = WindowsDirectoryScanner::with_lister(Arc::clone(fs), config);
        let mut sink = CollectingSink::default();
        let result = scanner.scan(&target(display), options, &mut sink, &ScanControl::new());
        (result, sink)
    }

    fn fixture() -> Arc<FakeFs> {
        let fs = FakeFs::new().root(ROOT);
        fs.bulk(ROOT, 10, 20, 100)
            .file(&format!("{ROOT}\\readme.txt"), 7)
            .file(&format!("{ROOT}\\Ünïcödé 文件.txt"), 3)
            .dir(&format!("{ROOT}\\d0000\\nested"))
            .file(&format!("{ROOT}\\d0000\\nested\\deep.bin"), 1_000)
    }

    fn sorted_paths(sink: &CollectingSink) -> Vec<String> {
        let mut v: Vec<String> = sink
            .records
            .iter()
            .map(|r| r.display_path.clone())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn counts_totals_paths_and_ids_match_the_fixture() {
        let fs = fixture();
        let (result, sink) = run(&fs, ROOT, &options(1), EnumeratorConfig::default());
        let outcome = result.unwrap();
        // 1 root + 10 dirs + nested = 12 folders; 200 + 2 + 1 = 203 files.
        assert_eq!(outcome.folders_seen, 12);
        assert_eq!(outcome.files_seen, 203);
        assert_eq!(outcome.logical_bytes, 200 * 100 + 7 + 3 + 1_000);
        assert_eq!(outcome.errors, 0);
        assert_eq!(sink.records.len(), 215);
        assert!(sink.errors.is_empty());

        let root = sink.records.iter().find(|r| r.depth == 0).unwrap();
        assert_eq!(root.node_id, NodeId(1));
        assert_eq!(root.parent_id, None);
        assert_eq!(root.display_path, ROOT);
        assert_eq!(root.name, ROOT);
        assert_eq!(root.object_type, ObjectType::Directory);
        assert!(root.attributes.unwrap() & FILE_ATTRIBUTE_DIRECTORY != 0);

        let ids: HashSet<i64> = sink.records.iter().map(|r| r.node_id.0).collect();
        assert_eq!(ids.len(), sink.records.len(), "node ids unique");
        let by_id: std::collections::HashMap<i64, &FileRecord> =
            sink.records.iter().map(|r| (r.node_id.0, r)).collect();
        for r in &sink.records {
            if let Some(parent) = r.parent_id {
                let p = by_id[&parent.0];
                assert_eq!(r.depth, p.depth + 1);
                assert_eq!(r.display_path, join_display(&p.display_path, &r.name));
                assert_eq!(p.object_type, ObjectType::Directory);
            }
        }
        let deep = sink.records.iter().find(|r| r.name == "deep.bin").unwrap();
        assert_eq!(deep.display_path, "D:\\Data\\d0000\\nested\\deep.bin");
        assert_eq!(deep.depth, 3);
        assert_eq!(deep.logical_size, 1_000);
        assert_eq!(deep.created_at, Some(1_577_836_800_000));
        assert_eq!(deep.modified_at, Some(1_577_836_801_000));
        assert!(sink.records.iter().any(|r| r.name == "Ünïcödé 文件.txt"));
        // Default options ask for allocated size + identity: every file
        // carries them (fake: cluster-rounded), directories never do.
        for r in &sink.records {
            match r.object_type {
                ObjectType::File => {
                    assert_eq!(
                        r.allocated_size,
                        Some(r.logical_size.div_ceil(4_096) * 4_096),
                        "{}",
                        r.display_path
                    );
                    assert_eq!(r.hard_link_count, Some(1));
                    assert_eq!(r.file_identity.as_ref().map(Vec::len), Some(24));
                }
                _ => {
                    assert!(r.allocated_size.is_none() && r.file_identity.is_none());
                }
            }
        }
        assert_eq!(
            outcome.allocated_bytes,
            sink.records
                .iter()
                .filter_map(|r| r.allocated_size)
                .sum::<u64>()
        );
    }

    /// Sink that takes its time, so the collector really is the bottleneck and
    /// the enumeration workers really do block on the channel.
    #[derive(Default)]
    struct SlowSink {
        inner: CollectingSink,
        delay: Duration,
    }

    impl ScanSink for SlowSink {
        fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), AppError> {
            thread::sleep(self.delay);
            self.inner.records(batch)
        }
        fn error(&mut self, error: ScanErrorRecord) -> Result<(), AppError> {
            self.inner.error(error)
        }
        fn progress(&mut self, progress: ScanProgress) -> Result<(), AppError> {
            self.inner.progress(progress)
        }
    }

    /// The walker's channel is the *first* of the pipeline's two bounded
    /// queues; before this it was the unmeasured one, which is why the reported
    /// `peak_queue_depth` described roughly half the records actually resident.
    #[test]
    fn the_enumerate_channel_reports_its_own_occupancy_and_backpressure() {
        let fs = fixture();
        let config = EnumeratorConfig {
            // One chunk per record and a single slot: the workers cannot get
            // ahead of a collector that sleeps per batch.
            chunk_records: 1,
            channel_capacity: 1,
            ..EnumeratorConfig::default()
        };
        let options = ScanOptions {
            worker_budget: 2,
            batch_size: 1,
            ..ScanOptions::default()
        };
        let gauge = Arc::new(ScannerQueueGauge::default());
        let mut sink = SlowSink {
            delay: Duration::from_micros(500),
            ..SlowSink::default()
        };
        let scanner = WindowsDirectoryScanner::with_lister(Arc::clone(&fs), config);
        let outcome = crate::scan::pipeline::with_scanner_queue_gauge(Arc::clone(&gauge), || {
            scanner.scan(&target(ROOT), &options, &mut sink, &ScanControl::new())
        })
        .unwrap();
        assert_eq!(outcome.files_seen, 203);

        let mut metrics = crate::scan::pipeline::PipelineMetrics::default();
        gauge.read_into(&mut metrics);
        assert_eq!(metrics.scanner_queue_capacity, 1);
        assert_eq!(metrics.scanner_chunk_records, 1);
        assert_eq!(metrics.scanner_workers, 2, "one partial chunk per worker");
        assert!(
            metrics.peak_scanner_queue_depth > 0,
            "the queue was used: {metrics:?}"
        );
        assert!(
            // Many producers, so one blocked mid-handover per worker, plus the
            // one already received but not yet uncounted.
            metrics.peak_scanner_queue_depth
                <= metrics.scanner_queue_capacity + metrics.scanner_workers + 1,
            "occupancy stays inside capacity + workers + 1: {metrics:?}"
        );
        assert!(
            metrics.scanner_backpressure_waits > 0,
            "a slow collector must push back on the workers: {metrics:?}"
        );

        // Both queues in one number, in records — what ADR-004 decision 1 was
        // read as bounding but never covered.
        let pipeline = crate::scan::pipeline::PipelineConfig {
            batch_size: 10,
            queue_capacity_batches: 4,
            ..crate::scan::pipeline::PipelineConfig::default()
        };
        assert_eq!(
            metrics.records_in_flight_bound(&pipeline),
            // (2 workers + 1 slot) × 1 record + 10 + 4 × 10
            3 + 10 + 40
        );
    }

    /// A scanner nobody instrumented must still work; it simply reports zeros.
    #[test]
    fn the_walker_runs_unchanged_without_an_installed_gauge() {
        let fs = fixture();
        let (result, sink) = run(&fs, ROOT, &options(2), EnumeratorConfig::default());
        assert_eq!(result.unwrap().files_seen, 203);
        assert_eq!(sink.records.len(), 215);
    }

    #[test]
    fn worker_count_does_not_change_the_result() {
        let fs = fixture();
        let (r1, s1) = run(&fs, ROOT, &options(1), EnumeratorConfig::default());
        let (r4, s4) = run(&fs, ROOT, &options(4), EnumeratorConfig::default());
        let (r64, s64) = run(&fs, ROOT, &options(64), EnumeratorConfig::default());
        assert_eq!(r1.unwrap(), r4.unwrap());
        assert_eq!(sorted_paths(&s1), sorted_paths(&s4));
        assert_eq!(sorted_paths(&s1), sorted_paths(&s64));
        assert_eq!(r64.unwrap().files_seen, 203);
    }

    #[test]
    fn batches_respect_batch_size_and_chunking() {
        let fs = fixture();
        let opts = ScanOptions {
            batch_size: 7,
            ..options(3)
        };
        let cfg = EnumeratorConfig {
            chunk_records: 5,
            channel_capacity: 2,
            ..EnumeratorConfig::default()
        };
        let scanner = WindowsDirectoryScanner::with_lister(Arc::clone(&fs), cfg);
        struct SizeSink(CollectingSink, Vec<usize>);
        impl ScanSink for SizeSink {
            fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), AppError> {
                self.1.push(batch.len());
                self.0.records(batch)
            }
            fn error(&mut self, e: ScanErrorRecord) -> Result<(), AppError> {
                self.0.error(e)
            }
            fn progress(&mut self, p: ScanProgress) -> Result<(), AppError> {
                self.0.progress(p)
            }
        }
        let mut sink = SizeSink(CollectingSink::default(), Vec::new());
        scanner
            .scan(&target(ROOT), &opts, &mut sink, &ScanControl::new())
            .unwrap();
        assert_eq!(sink.0.records.len(), 215);
        assert!(sink.1.iter().all(|n| *n <= 7), "{:?}", sink.1);
        assert!(sink.1.iter().filter(|n| **n == 7).count() >= 30);
    }

    #[test]
    fn denied_directory_is_recorded_with_os_code_and_scan_continues() {
        let fs = fixture().deny(&format!("{ROOT}\\d0003"), ACCESS_DENIED);
        let (result, sink) = run(&fs, ROOT, &options(2), EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(outcome.errors, 1);
        // The denied directory itself is still a record …
        let denied = sink
            .records
            .iter()
            .find(|r| r.name == "d0003")
            .expect("denied dir record");
        assert_eq!(denied.object_type, ObjectType::Directory);
        // … its children are not …
        assert!(!sink
            .records
            .iter()
            .any(|r| r.display_path.starts_with("D:\\Data\\d0003\\")));
        // … and the error is preserved with the Win32 code and node id.
        let err = &sink.errors[0];
        assert_eq!(err.os_code, Some(5));
        assert_eq!(err.path, "D:\\Data\\d0003");
        assert_eq!(err.node_id, Some(denied.node_id));
        assert_eq!(err.phase, PHASE_ENUMERATE);
        assert_eq!(outcome.files_seen, 203 - 20);
        assert_eq!(outcome.folders_seen, 12);
    }

    #[test]
    fn root_open_failure_is_fatal_and_typed() {
        let fs = fixture().deny(ROOT, ACCESS_DENIED);
        let (result, sink) = run(&fs, ROOT, &options(2), EnumeratorConfig::default());
        match result {
            Err(ScanFailure::RootInaccessible(err)) => {
                assert_eq!(err.code, "SCAN_ROOT_INACCESSIBLE");
                assert_eq!(err.os_code, Some(5));
                assert_eq!(err.category, ErrorCategory::Permission);
                assert_eq!(err.path.as_deref(), Some(ROOT));
            }
            other => panic!("expected RootInaccessible, got {other:?}"),
        }
        assert!(sink.records.is_empty());

        let (result, _) = run(
            &FakeFs::new(),
            "\\\\srv\\gone",
            &options(1),
            EnumeratorConfig::default(),
        );
        assert!(
            matches!(result, Err(ScanFailure::RootInaccessible(e)) if e.os_code == Some(PATH_NOT_FOUND as i32))
        );

        let fs = FakeFs::new()
            .root("\\\\srv\\share")
            .deny("\\\\srv\\share", BAD_NETPATH);
        let (result, _) = run(
            &fs,
            "\\\\srv\\share",
            &options(1),
            EnumeratorConfig::default(),
        );
        assert!(
            matches!(result, Err(ScanFailure::RootInaccessible(e)) if e.category == ErrorCategory::Network && e.retryable)
        );
    }

    #[test]
    fn empty_root_completes_with_only_the_root_record() {
        let fs = FakeFs::new().root("E:\\");
        let (result, sink) = run(&fs, "E:\\", &options(2), EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(outcome.folders_seen, 1);
        assert_eq!(sink.records.len(), 1);
        assert_eq!(sink.records[0].display_path, "E:\\");
    }

    #[test]
    fn listing_that_breaks_midway_keeps_earlier_entries_and_records_the_error() {
        // 2 dot entries + 3 real entries yielded, then the listing breaks.
        let fs = fixture().break_after(&format!("{ROOT}\\d0001"), 5, 59);
        let (result, sink) = run(&fs, ROOT, &options(1), EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(outcome.errors, 1);
        let under = sink
            .records
            .iter()
            .filter(|r| r.display_path.starts_with("D:\\Data\\d0001\\"))
            .count();
        assert_eq!(under, 3);
        assert_eq!(sink.errors[0].os_code, Some(59));
        assert_eq!(sink.errors[0].path, "D:\\Data\\d0001");
    }

    #[test]
    fn cancellation_is_observed_promptly_and_partial_results_are_flushed() {
        let fs = FakeFs::new().root(ROOT).bulk(ROOT, 4, 2_000, 1);
        for d in 0..4 {
            fs.slow(&format!("{ROOT}\\d{d:04}"), Duration::from_micros(200));
        }
        let cfg = EnumeratorConfig {
            cancel_check_interval: 64,
            ..EnumeratorConfig::default()
        };
        let scanner = WindowsDirectoryScanner::with_lister(Arc::clone(&fs), cfg);
        let control = ScanControl::new();
        let canceller = {
            let control = control.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                control.cancel();
            })
        };
        let started = Instant::now();
        let mut sink = CollectingSink::default();
        let result = scanner.scan(&target(ROOT), &options(4), &mut sink, &control);
        canceller.join().unwrap();
        assert!(matches!(result, Err(ScanFailure::Cancelled)));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancel took {:?}",
            started.elapsed()
        );
        assert!(!sink.records.is_empty(), "discovered records are persisted");
        assert!(sink.records.len() < 8_005, "scan did not run to completion");
    }

    #[test]
    fn sink_failure_stops_workers_without_hanging() {
        struct FailingSink(usize);
        impl ScanSink for FailingSink {
            fn records(&mut self, _: Vec<FileRecord>) -> Result<(), AppError> {
                self.0 += 1;
                if self.0 >= 2 {
                    Err(AppError::database("DISK_FULL", "no space"))
                } else {
                    Ok(())
                }
            }
            fn error(&mut self, _: ScanErrorRecord) -> Result<(), AppError> {
                Ok(())
            }
            fn progress(&mut self, _: ScanProgress) -> Result<(), AppError> {
                Ok(())
            }
        }
        let fs = FakeFs::new().root(ROOT).bulk(ROOT, 20, 500, 1);
        let cfg = EnumeratorConfig {
            channel_capacity: 1,
            ..EnumeratorConfig::default()
        };
        let scanner = WindowsDirectoryScanner::with_lister(Arc::clone(&fs), cfg);
        let mut sink = FailingSink(0);
        let started = Instant::now();
        let result = scanner.scan(&target(ROOT), &options(4), &mut sink, &ScanControl::new());
        assert!(matches!(result, Err(ScanFailure::Sink(e)) if e.code == "DISK_FULL"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn reparse_points_are_recorded_and_never_followed_by_default() {
        let fs = fixture()
            .dir("D:\\Elsewhere")
            .file("D:\\Elsewhere\\ext.bin", 50)
            .link(
                &format!("{ROOT}\\junction"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Elsewhere",
            )
            .entry(
                ROOT,
                raw(
                    "compressed.bin",
                    0x20 | FILE_ATTRIBUTE_REPARSE_POINT,
                    400,
                    IO_REPARSE_TAG_WOF,
                ),
            )
            .entry(
                ROOT,
                raw(
                    "filelink",
                    0x20 | FILE_ATTRIBUTE_REPARSE_POINT,
                    0,
                    IO_REPARSE_TAG_SYMLINK,
                ),
            );
        let (result, sink) = run(&fs, ROOT, &options(2), EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(outcome.errors, 0);
        let junction = sink.records.iter().find(|r| r.name == "junction").unwrap();
        assert_eq!(junction.object_type, ObjectType::ReparsePoint);
        assert_eq!(junction.reparse_tag, Some(IO_REPARSE_TAG_MOUNT_POINT));
        assert!(
            !sink.records.iter().any(|r| r.name == "ext.bin"),
            "not followed"
        );
        let wof = sink
            .records
            .iter()
            .find(|r| r.name == "compressed.bin")
            .unwrap();
        assert_eq!(wof.object_type, ObjectType::File);
        assert_eq!(wof.logical_size, 400);
        assert_eq!(wof.reparse_tag, Some(IO_REPARSE_TAG_WOF));
        let filelink = sink.records.iter().find(|r| r.name == "filelink").unwrap();
        assert_eq!(filelink.object_type, ObjectType::ReparsePoint);
        // Reparse metadata can be switched off (Quick profile).
        let opts = ScanOptions {
            collect_reparse_metadata: false,
            ..options(1)
        };
        let (_, sink) = run(&fs, ROOT, &opts, EnumeratorConfig::default());
        assert!(sink.records.iter().all(|r| r.reparse_tag.is_none()));
    }

    #[test]
    fn follow_policies_descend_with_cycle_and_double_count_guards() {
        let fs = fixture()
            .dir("D:\\Elsewhere")
            .file("D:\\Elsewhere\\ext.bin", 50)
            .dir("D:\\Other")
            .file("D:\\Other\\o.bin", 5)
            .link(
                &format!("{ROOT}\\mount"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Elsewhere",
            )
            .link(
                &format!("{ROOT}\\mount2"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Elsewhere",
            )
            .link(&format!("{ROOT}\\sym"), IO_REPARSE_TAG_SYMLINK, "D:\\Other")
            .link(
                &format!("{ROOT}\\d0002\\up"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Data",
            )
            .link(
                &format!("{ROOT}\\d0002\\inside"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Data\\d0001",
            );

        // MountPointsOnly: mount followed once, mount2 flagged, sym not followed.
        let opts = ScanOptions {
            reparse_policy: ReparsePolicy::MountPointsOnly,
            ..options(3)
        };
        let (result, sink) = run(&fs, ROOT, &opts, EnumeratorConfig::default());
        let outcome = result.unwrap();
        let ext: Vec<_> = sink
            .records
            .iter()
            .filter(|r| r.name == "ext.bin")
            .collect();
        assert_eq!(ext.len(), 1, "external target enumerated exactly once");
        let mount = sink.records.iter().find(|r| r.name == "mount").unwrap();
        assert_eq!(ext[0].parent_id, Some(mount.node_id));
        assert_eq!(ext[0].display_path, "D:\\Data\\mount\\ext.bin");
        assert!(!sink.records.iter().any(|r| r.name == "o.bin"));
        let reparse_errors: Vec<_> = sink
            .errors
            .iter()
            .filter(|e| e.phase == PHASE_REPARSE)
            .collect();
        // mount2 (already enumerated), up (cycle), inside (inside root) → 3.
        assert_eq!(reparse_errors.len(), 3, "{reparse_errors:?}");
        assert!(reparse_errors
            .iter()
            .any(|e| e.path.ends_with("\\mount2") && e.message.contains("already")));
        assert!(reparse_errors
            .iter()
            .any(|e| e.path.ends_with("\\up") && e.message.contains("cycle")));
        assert!(reparse_errors
            .iter()
            .any(|e| e.path.ends_with("\\inside") && e.message.contains("inside the scan root")));
        assert_eq!(outcome.errors, 3);
        // No infinite descent: record count is bounded.
        assert!(sink.records.len() < 300);

        // Always: symlink also followed.
        let opts = ScanOptions {
            reparse_policy: ReparsePolicy::Always,
            ..options(2)
        };
        let (result, sink) = run(&fs, ROOT, &opts, EnumeratorConfig::default());
        result.unwrap();
        assert!(sink
            .records
            .iter()
            .any(|r| r.display_path == "D:\\Data\\sym\\o.bin"));
    }

    #[test]
    fn overlapping_link_targets_are_followed_once() {
        // Case A: the descendant link ("mount3" -> D:\Elsewhere\Sub) is
        // declared *after* the link that already covers it ("mount" ->
        // D:\Elsewhere). It must be refused, not double-counted.
        let fs = fixture()
            .dir("D:\\Elsewhere")
            .file("D:\\Elsewhere\\ext.bin", 50)
            .dir("D:\\Elsewhere\\Sub")
            .file("D:\\Elsewhere\\Sub\\s.bin", 9)
            .link(
                &format!("{ROOT}\\mount"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Elsewhere",
            )
            .link(
                &format!("{ROOT}\\mount3"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Elsewhere\\Sub",
            )
            // Alias so the fake can list the linked subdirectory: FakeFs::link()
            // snapshots the target's entries at call time, so `mount` already
            // carries a "Sub" entry; this just registers dirs["...\mount\Sub"].
            .file(&format!("{ROOT}\\mount\\Sub\\s.bin"), 9);
        let opts = ScanOptions {
            reparse_policy: ReparsePolicy::MountPointsOnly,
            ..options(3)
        };
        let (result, sink) = run(&fs, ROOT, &opts, EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(
            sink.errors
                .iter()
                .filter(|e| e.phase == PHASE_ENUMERATE)
                .count(),
            0,
            "no enumerate-phase errors: {:?}",
            sink.errors
        );
        let s_bin: Vec<_> = sorted_paths(&sink)
            .into_iter()
            .filter(|p| p.ends_with("s.bin"))
            .collect();
        assert_eq!(s_bin, vec!["D:\\Data\\mount\\Sub\\s.bin".to_string()]);
        assert!(sink
            .records
            .iter()
            .any(|r| r.name == "ext.bin" && r.display_path == "D:\\Data\\mount\\ext.bin"));
        assert_eq!(outcome.files_seen, 207);
        let reparse_errors: Vec<_> = sink
            .errors
            .iter()
            .filter(|e| e.phase == PHASE_REPARSE)
            .collect();
        assert_eq!(reparse_errors.len(), 1, "{reparse_errors:?}");
        assert!(reparse_errors
            .iter()
            .any(|e| e.path.ends_with("\\mount3") && e.message.contains("already")));
        assert_eq!(outcome.errors, 1);

        // Case B: the same two links, declared in the opposite order. The
        // narrower link ("mount3") is scheduled first and wins; the wider
        // link ("mount") overlaps it and is refused entirely, including its
        // non-overlapping sibling (ext.bin) — the accepted trade-off.
        let fs = fixture()
            .dir("D:\\Elsewhere")
            .file("D:\\Elsewhere\\ext.bin", 50)
            .dir("D:\\Elsewhere\\Sub")
            .file("D:\\Elsewhere\\Sub\\s.bin", 9)
            .link(
                &format!("{ROOT}\\mount3"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Elsewhere\\Sub",
            )
            .link(
                &format!("{ROOT}\\mount"),
                IO_REPARSE_TAG_MOUNT_POINT,
                "D:\\Elsewhere",
            );
        let (result, sink) = run(&fs, ROOT, &opts, EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(
            sink.errors
                .iter()
                .filter(|e| e.phase == PHASE_ENUMERATE)
                .count(),
            0,
            "no enumerate-phase errors: {:?}",
            sink.errors
        );
        let s_bin: Vec<_> = sorted_paths(&sink)
            .into_iter()
            .filter(|p| p.ends_with("s.bin"))
            .collect();
        assert_eq!(s_bin, vec!["D:\\Data\\mount3\\s.bin".to_string()]);
        assert!(!sink.records.iter().any(|r| r.name == "ext.bin"));
        assert_eq!(outcome.files_seen, 206);
        let reparse_errors: Vec<_> = sink
            .errors
            .iter()
            .filter(|e| e.phase == PHASE_REPARSE)
            .collect();
        assert_eq!(reparse_errors.len(), 1, "{reparse_errors:?}");
        assert!(reparse_errors
            .iter()
            .any(|e| e.path.ends_with("\\mount") && e.message.contains("already")));
        assert_eq!(outcome.errors, 1);
    }

    #[test]
    fn exclusions_skip_names_and_subtrees() {
        let fs = fixture()
            .file(&format!("{ROOT}\\d0004\\junk.tmp"), 9)
            .file(&format!("{ROOT}\\junk2.TMP"), 9);
        let opts = ScanOptions {
            exclusions: vec!["*.tmp".into(), "D:\\Data\\d0005".into(), "nested".into()],
            ..options(2)
        };
        let (result, sink) = run(&fs, ROOT, &opts, EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert!(!sink
            .records
            .iter()
            .any(|r| r.name.to_lowercase().ends_with(".tmp")));
        assert!(!sink
            .records
            .iter()
            .any(|r| r.display_path.starts_with("D:\\Data\\d0005")));
        assert!(!sink.records.iter().any(|r| r.name == "deep.bin"));
        assert_eq!(outcome.folders_seen, 12 - 2);
        assert_eq!(outcome.files_seen, 203 - 20 - 1);
    }

    #[test]
    fn long_paths_beyond_260_chars_are_enumerated_and_preserved() {
        let fs = FakeFs::new().root(ROOT);
        let mut path = ROOT.to_string();
        for i in 0..20 {
            path = format!("{path}\\level-{i:02}-abcdefghijklmnopqrstuvwxyz");
            fs.dir(&path);
        }
        fs.file(&format!("{path}\\leaf.txt"), 42);
        assert!(path.len() > 260);
        let (result, sink) = run(&fs, ROOT, &options(2), EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(outcome.folders_seen, 21);
        assert_eq!(outcome.files_seen, 1);
        let leaf = sink.records.iter().find(|r| r.name == "leaf.txt").unwrap();
        assert_eq!(leaf.display_path, format!("{path}\\leaf.txt"));
        assert_eq!(leaf.depth, 21);
    }

    #[test]
    fn depth_limit_records_but_does_not_descend() {
        let fs = fixture();
        let cfg = EnumeratorConfig {
            max_depth: 1,
            ..EnumeratorConfig::default()
        };
        let (result, sink) = run(&fs, ROOT, &options(1), cfg);
        let outcome = result.unwrap();
        // Directories deeper than the limit are recorded but not descended.
        assert!(sink.records.iter().any(|r| r.name == "nested"));
        assert!(!sink.records.iter().any(|r| r.name == "deep.bin"));
        assert_eq!(outcome.errors, 1);
        assert!(sink.errors.iter().all(|e| e.message.contains("nesting")));
    }

    #[test]
    fn invalid_utf16_names_are_stored_lossily_but_still_counted() {
        let mut bad = raw("x", 0x20, 11, 0);
        bad.name_wide = vec![b'b' as u16, 0xD800, b'd' as u16];
        bad.name = String::from_utf16_lossy(&bad.name_wide);
        let fs = FakeFs::new().root(ROOT).entry(ROOT, bad);
        let (result, sink) = run(&fs, ROOT, &options(1), EnumeratorConfig::default());
        assert_eq!(result.unwrap().files_seen, 1);
        let r = sink.records.iter().find(|r| r.logical_size == 11).unwrap();
        assert_eq!(r.name, "b\u{FFFD}d");
    }

    #[test]
    fn many_records_stream_with_bounded_channel_and_frontier() {
        // 300 dirs × 300 files = 90k records through a 2-chunk channel.
        let fs = FakeFs::new().root(ROOT).bulk(ROOT, 300, 300, 3);
        let cfg = EnumeratorConfig {
            chunk_records: 128,
            channel_capacity: 2,
            ..EnumeratorConfig::default()
        };
        let (result, sink) = run(&fs, ROOT, &options(8), cfg);
        let outcome = result.unwrap();
        assert_eq!(outcome.files_seen, 90_000);
        assert_eq!(outcome.folders_seen, 301);
        assert_eq!(outcome.logical_bytes, 270_000);
        assert_eq!(sink.records.len(), 90_301);
        assert_eq!(fs.opens.load(std::sync::atomic::Ordering::Relaxed), 301);
    }

    // ---- Phase 06: per-file handle metadata --------------------------------

    fn info_calls(fs: &FakeFs) -> usize {
        fs.info_calls.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[test]
    fn quick_profile_never_opens_a_file_handle() {
        let fs = fixture();
        let opts = ScanOptions {
            collect_allocated_size: false,
            collect_file_identity: false,
            ..options(2)
        };
        let (result, sink) = run(&fs, ROOT, &opts, EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(info_calls(&fs), 0);
        assert_eq!(outcome.allocated_bytes, 0);
        assert!(sink.records.iter().all(|r| r.allocated_size.is_none()
            && r.file_identity.is_none()
            && r.hard_link_count.is_none()));
    }

    #[test]
    fn identity_and_allocation_are_requested_independently() {
        let fs = fixture();
        let opts = ScanOptions {
            collect_allocated_size: false,
            collect_file_identity: true,
            ..options(2)
        };
        let (_, sink) = run(&fs, ROOT, &opts, EnumeratorConfig::default());
        let files: Vec<_> = sink
            .records
            .iter()
            .filter(|r| r.object_type == ObjectType::File)
            .collect();
        assert!(!files.is_empty());
        assert!(files
            .iter()
            .all(|r| r.allocated_size.is_none() && r.file_identity.is_some()));
        // One handle per file, none for directories.
        assert_eq!(info_calls(&fs), files.len());
    }

    #[test]
    fn metadata_failure_is_recorded_per_file_and_never_substitutes_logical_size() {
        let fs = FakeFs::new()
            .root(ROOT)
            .file("D:\\Data\\ok.bin", 5_000)
            .file("D:\\Data\\locked.bin", 7_000)
            .deny_info("D:\\Data\\locked.bin", ACCESS_DENIED);
        let (result, sink) = run(&fs, ROOT, &options(1), EnumeratorConfig::default());
        let outcome = result.unwrap();
        assert_eq!(outcome.files_seen, 2);
        assert_eq!(outcome.errors, 1);
        let locked = sink
            .records
            .iter()
            .find(|r| r.name == "locked.bin")
            .unwrap();
        assert_eq!(locked.logical_size, 7_000);
        assert_eq!(locked.allocated_size, None, "unknown, not the logical size");
        assert_eq!(locked.file_identity, None);
        let ok = sink.records.iter().find(|r| r.name == "ok.bin").unwrap();
        assert_eq!(ok.allocated_size, Some(8_192));
        assert_eq!(outcome.allocated_bytes, 8_192);
        let err = &sink.errors[0];
        assert_eq!(err.phase, PHASE_METADATA);
        assert_eq!(err.node_id, Some(locked.node_id));
        assert_eq!(err.os_code, Some(ACCESS_DENIED as i32));
        assert_eq!(err.path, "D:\\Data\\locked.bin");
    }

    #[test]
    fn hard_links_keep_every_entry_and_share_identity() {
        let fs = FakeFs::new()
            .root(ROOT)
            .dir("D:\\Data\\a")
            .dir("D:\\Data\\b")
            .hard_link("D:\\Data\\a\\one.bin", "D:\\Data\\b\\two.bin", 4_000)
            .file("D:\\Data\\solo.bin", 10);
        let (result, sink) = run(&fs, ROOT, &options(2), EnumeratorConfig::default());
        let outcome = result.unwrap();
        // Entry/logical view counts both names (PRD FR-304).
        assert_eq!(outcome.files_seen, 3);
        assert_eq!(outcome.logical_bytes, 8_010);
        let one = sink.records.iter().find(|r| r.name == "one.bin").unwrap();
        let two = sink.records.iter().find(|r| r.name == "two.bin").unwrap();
        let solo = sink.records.iter().find(|r| r.name == "solo.bin").unwrap();
        assert_eq!(one.hard_link_count, Some(2));
        assert_eq!(two.hard_link_count, Some(2));
        assert_eq!(one.file_identity, two.file_identity);
        assert!(one.file_identity.is_some());
        assert_ne!(one.file_identity, solo.file_identity);
        assert_eq!(solo.hard_link_count, Some(1));
    }
}
