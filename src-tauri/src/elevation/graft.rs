//! Turns one elevated pipe conversation into rows the rest of the app already
//! understands.
//!
//! [`ScanGraft`] implements `omnispace_helper::client::EntrySink` — the trait
//! the helper crate's breadth-first walk drives — over
//! [`crate::scan::traits::ScanSink`], the exact seam `MockScanner` and the
//! Windows scanner already write through. Nothing here knows about SQLite:
//! `elevation::index` owns opening a scan's database, resolving the anchor and
//! the id base, and handing this module a plain `&mut dyn ScanSink` plus the
//! two numbers ([`Anchor`] and the next id to allocate) it needs to start.
//!
//! **Id space.** Elevated grafts allocate from [`ELEVATED_NODE_ID_BASE`]
//! upward — a reserved range the ordinary walker
//! (`scan/windows/enumerate.rs`'s `next_id: AtomicI64::new(2)`) cannot reach:
//! it would need 4.6×10^18 nodes to get there. The two spaces are disjoint by
//! construction, not by convention, which is what
//! [`the_elevated_id_base_leaves_room_the_walker_could_never_reach`] pins.
//!
//! **Anchor.** The elevated root is never a new node — the directory a scan
//! could not read already has a row, written by its parent's own listing
//! before the walker's `open_dir` failed. `elevation::index` resolves that row
//! (by `display_path`) before this graft is ever constructed and hands it in
//! as [`Anchor`]; every id this graft allocates for a child of that directory
//! chains off `anchor.node_id`, and every id one level deeper chains off
//! whichever id this graft itself allocated for the directory above it. Scan
//! rollups (`directory_stats`) therefore work unchanged, because the grafted
//! subtree hangs off the real parent chain rather than floating beside it.
//!
//! **Duplicates.** Only the anchor can already have children — a listing that
//! broke part-way through. `existing_children` maps each name already
//! present under the anchor at the moment this graft opened to the id and
//! object type already written for it; a name in it is never re-inserted
//! (still counted in `entries_seen`, because the helper genuinely reported
//! it), but when the existing row is itself a directory it is still queued
//! for descent, keyed by its *existing* id rather than a freshly allocated
//! one. Skipping the row entirely — the earlier behaviour — left a directory
//! whose listing broke part-way through the first time with its whole
//! subtree silently unread forever, with no `scan_errors` row explaining the
//! gap; reusing its id instead lets the walk still reach it without writing
//! a duplicate row. Every directory deeper than the anchor is one this walk
//! itself is discovering for the first time and can have no existing
//! children to collide with.

use std::collections::HashMap;

use omnispace_helper::client::{Child, ClientError, Dir, EntrySink, SinkError};
use omnispace_helper::protocol::{DirEntry, RefusalCode};

use crate::domain::{FileRecord, NodeId, ObjectType, ScanErrorRecord};
use crate::error::{AppError, ErrorCategory};
use crate::scan::traits::ScanSink;
use crate::scan::windows::path::join_display;

/// Reserved node-id space for elevated grafts (issue #27). See the module
/// doc for why this can never collide with the ordinary walker's ids.
pub const ELEVATED_NODE_ID_BASE: i64 = 1 << 62;

/// `scan_errors.phase` for every row this module writes — distinguishes a
/// refusal the elevated helper reported from one the ordinary unelevated
/// walker did, even though both live in the same table.
pub const ELEVATED_PHASE: &str = "elevated";

/// The elevated root's directory could not be found in the scan it was
/// launched against. Surfaced before the UAC prompt where possible
/// (`commands::elevation::start` checks the same thing the graft revalidates
/// here — "revalidate before destructive mutation").
pub const ELEVATION_ROOT_NOT_IN_SCAN: &str = "ELEVATION_ROOT_NOT_IN_SCAN";

/// The helper this build launched does not speak this build's protocol.
/// Reached by both the in-band `ErrorFrame` and a helper that exits before
/// its pipe ever exists (issue #27 acceptance criterion 4).
pub const ELEVATION_HELPER_MISMATCH: &str = "ELEVATION_HELPER_MISMATCH";

/// The scan database row an elevated root graft attaches to.
///
/// Resolved once, by `elevation::index`, against `nodes.display_path` —
/// looked up before a single byte crosses the pipe, so a scan that does not
/// contain this root refuses before the user ever sees a UAC prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Anchor {
    pub node_id: NodeId,
    pub depth: u32,
}

/// One name already present under the anchor when this graft opened — the
/// id already written for it, and whether that row is itself a directory.
/// See the module doc's "Duplicates" section for why a directory here still
/// gets queued for descent (at this id) instead of being dropped outright.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExistingChild {
    pub node_id: NodeId,
    pub is_directory: bool,
}

/// The pure half of a graft: id allocation, the anchor and the dedup set.
/// Holds no sink, so it never decides how (or whether) a row is persisted —
/// only what row it would be. Split out from [`ScanGraft`] so the SQLite
/// implementation in `elevation::index` can own its
/// `crate::db::ScanWriter` directly (as `&mut dyn ScanSink`, one call at a
/// time) rather than fighting a self-referential struct to hold both a sink
/// and a borrow of it.
pub struct GraftState {
    root_path: String,
    anchor: Anchor,
    anchor_key: u64,
    next_id: i64,
    entries_seen: u64,
    existing_children: HashMap<String, ExistingChild>,
}

impl GraftState {
    /// `next_id` is the first id this graft will hand out — computed by
    /// `elevation::index` as `MAX(id) + 1` over the reserved range, so
    /// successive grafts on the same scan continue after each other with no
    /// counter to lose across process restarts.
    pub fn new(
        root_path: impl Into<String>,
        anchor: Anchor,
        next_id: i64,
        existing_children: HashMap<String, ExistingChild>,
    ) -> Self {
        // `NodeId` is `i64`, but every id this graft is ever handed back
        // (its own anchor, or a child id it allocated itself) is
        // non-negative — `anchor_key` folds that into one infallible u64
        // once rather than a fallible conversion on every callback.
        let anchor_key = key_from_node_id(anchor.node_id);
        Self {
            root_path: root_path.into(),
            anchor,
            anchor_key,
            next_id,
            entries_seen: 0,
            existing_children,
        }
    }

    pub fn root(&self) -> Dir {
        Dir {
            path: self.root_path.clone(),
            key: self.anchor_key,
            depth: self.anchor.depth,
        }
    }

    /// Every `DirEntry` the helper reported, including names this graft
    /// skipped as duplicates of the anchor's existing children — the helper
    /// genuinely did the work of reporting them.
    pub fn entries_seen(&self) -> u64 {
        self.entries_seen
    }

    fn alloc_id(&mut self) -> NodeId {
        let id = self.next_id;
        self.next_id += 1;
        NodeId(id)
    }
}

fn node_id_from_key(key: u64) -> Result<NodeId, SinkError> {
    i64::try_from(key)
        .map(NodeId)
        .map_err(|_| SinkError("a directory key did not fit a signed 64-bit node id".into()))
}

/// The inverse of [`node_id_from_key`]: every id this graft is ever handed
/// back (the anchor, or a child id it allocated itself) is non-negative in
/// practice — ids start at `ELEVATED_NODE_ID_BASE` and would need ~4.6e18
/// allocations to overflow into negative territory — so callers treat this
/// as infallible. `debug_assert!` still catches a violation in tests rather
/// than folding it into key `0`, a value indistinguishable from a real node,
/// silently.
fn key_from_node_id(id: NodeId) -> u64 {
    match u64::try_from(id.0) {
        Ok(key) => key,
        Err(_) => {
            debug_assert!(false, "node id {} did not fit a u64 key", id.0);
            0
        }
    }
}

fn error_row(
    sink: &mut dyn ScanSink,
    dir: &Dir,
    os_code: Option<i32>,
    message: String,
) -> Result<(), SinkError> {
    let node_id = node_id_from_key(dir.key)?;
    sink.error(ScanErrorRecord {
        node_id: Some(node_id),
        path: dir.path.clone(),
        phase: ELEVATED_PHASE.to_string(),
        os_code,
        message,
    })
    .map_err(sink_error)
}

/// The shared body of [`EntrySink::entries`] for every backend: allocate ids,
/// classify each entry, dedup against the anchor's existing children, and
/// batch the result into `sink`.
pub(crate) fn graft_entries(
    state: &mut GraftState,
    sink: &mut dyn ScanSink,
    dir: &Dir,
    entries: Vec<DirEntry>,
    truncated: bool,
) -> Result<Vec<Child>, SinkError> {
    state.entries_seen += entries.len() as u64;
    let dir_id = node_id_from_key(dir.key)?;
    let is_anchor_listing = dir.key == state.anchor_key;

    let mut records = Vec::with_capacity(entries.len());
    let mut children = Vec::new();
    for entry in entries {
        if is_anchor_listing {
            if let Some(existing) = state.existing_children.get(&entry.name) {
                // Already has a row from the scan's own listing — never
                // write a duplicate. But if that row is itself a directory,
                // it still needs to be read: queue it for descent under its
                // *existing* id rather than allocating a new one, so its
                // subtree (which may be exactly the part the original scan
                // never got to) is not silently left unread. See the module
                // doc's "Duplicates" section.
                if existing.is_directory {
                    children.push(Child {
                        name: entry.name.clone(),
                        key: key_from_node_id(existing.node_id),
                    });
                }
                continue;
            }
        }
        let id = state.alloc_id();
        let object_type = classify(&entry);
        let display_path = join_display(&dir.path, &entry.name);
        if object_type == ObjectType::Directory {
            children.push(Child {
                name: entry.name.clone(),
                key: key_from_node_id(id),
            });
        }
        records.push(FileRecord {
            node_id: id,
            parent_id: Some(dir_id),
            depth: dir.depth + 1,
            name: entry.name,
            display_path,
            object_type,
            logical_size: entry.size,
            allocated_size: None,
            created_at: None,
            modified_at: entry.modified_ms,
            attributes: None,
            reparse_tag: None,
            owner_sid: None,
            file_identity: None,
            hard_link_count: None,
        });
    }

    if truncated {
        error_row(
            sink,
            dir,
            None,
            "this directory has more entries than one elevated listing can return".into(),
        )?;
    }
    if !records.is_empty() {
        sink.records(records).map_err(sink_error)?;
    }
    Ok(children)
}

pub(crate) fn graft_refused(
    sink: &mut dyn ScanSink,
    dir: &Dir,
    code: RefusalCode,
    message: &str,
) -> Result<(), SinkError> {
    error_row(sink, dir, os_code_for_refusal(code), message.to_string())
}

pub(crate) fn graft_not_read(
    sink: &mut dyn ScanSink,
    dir: &Dir,
    reason: &str,
) -> Result<(), SinkError> {
    error_row(sink, dir, None, reason.to_string())
}

/// Adapts one elevated walk onto one scan's `ScanSink`, borrowed for the
/// whole of the walk. The production (SQLite) implementation in
/// `elevation::index` owns its sink outright instead — see [`GraftState`]'s
/// doc for why — and calls [`graft_entries`]/[`graft_refused`]/
/// [`graft_not_read`] directly rather than going through this type.
pub struct ScanGraft<'a> {
    state: GraftState,
    sink: &'a mut dyn ScanSink,
}

impl<'a> ScanGraft<'a> {
    pub fn new(
        sink: &'a mut dyn ScanSink,
        root_path: impl Into<String>,
        anchor: Anchor,
        next_id: i64,
        existing_children: HashMap<String, ExistingChild>,
    ) -> Self {
        Self {
            state: GraftState::new(root_path, anchor, next_id, existing_children),
            sink,
        }
    }

    pub fn entries_seen(&self) -> u64 {
        self.state.entries_seen()
    }
}

impl EntrySink for ScanGraft<'_> {
    fn root(&self) -> Dir {
        self.state.root()
    }

    fn entries(
        &mut self,
        dir: &Dir,
        entries: Vec<DirEntry>,
        truncated: bool,
    ) -> Result<Vec<Child>, SinkError> {
        graft_entries(&mut self.state, self.sink, dir, entries, truncated)
    }

    fn refused(&mut self, dir: &Dir, code: RefusalCode, message: &str) -> Result<(), SinkError> {
        graft_refused(self.sink, dir, code, message)
    }

    fn not_read(&mut self, dir: &Dir, reason: &str) -> Result<(), SinkError> {
        graft_not_read(self.sink, dir, reason)
    }
}

/// A reparse point is reported as such regardless of whether the helper also
/// says it is a directory — the same priority the unelevated walker gives a
/// reparse tag over the directory bit, since this build never follows one
/// either way.
fn classify(entry: &DirEntry) -> ObjectType {
    if entry.is_reparse {
        ObjectType::ReparsePoint
    } else if entry.is_dir {
        ObjectType::Directory
    } else {
        ObjectType::File
    }
}

/// `RefusalCode` names *why* the helper would not enumerate; `os_code` names
/// the same Win32 vocabulary `ErrorCategory::for_os_code` already classifies
/// scan errors by, so a refused elevated directory re-enters
/// `elevation::denied_paths` exactly like any other permission failure.
fn os_code_for_refusal(code: RefusalCode) -> Option<i32> {
    match code {
        RefusalCode::AccessDenied => Some(5),
        RefusalCode::NotFound => Some(2),
        RefusalCode::PathRejected
        | RefusalCode::OutsideRoot
        | RefusalCode::WrongOpClass
        | RefusalCode::ReparsePoint
        | RefusalCode::Cancelled
        | RefusalCode::Failed => None,
    }
}

fn sink_error(err: AppError) -> SinkError {
    SinkError(err.message)
}

/// This build's protocol number does not match the helper's — the security
/// core of issue #27 acceptance criterion 4, reached by both the in-band
/// `ErrorFrame` this ADR-015 conversation can send and the out-of-band exit
/// code a helper refuses to even open a pipe with.
fn helper_mismatch(details: String) -> AppError {
    AppError::new(
        ErrorCategory::Internal,
        ELEVATION_HELPER_MISMATCH,
        "The privileged helper does not match this build.",
    )
    .with_details(details)
}

/// Map a client-side transport failure onto the error the UI renders.
///
/// [`ClientError::PidMismatch`] and every other transport failure become
/// [`crate::elevation::client::session_failed`] — the one code
/// `FakeElevationClient::scripted`'s `FakeOutcome::Failed` already produces,
/// so the panel has a single failure shape regardless of which layer noticed.
/// [`ClientError::ProtocolMismatch`] and [`ClientError::HelperExited`] with a
/// mismatch exit code both become [`ELEVATION_HELPER_MISMATCH`] instead,
/// because the user's remediation is different: reinstalling, not retrying.
pub fn map_client_error(err: ClientError) -> AppError {
    match err {
        ClientError::ProtocolMismatch { app, helper } => helper_mismatch(format!(
            "This build speaks protocol {app}; the helper answered with {helper}. Reinstall \
             OmniSpace so the application and its helper come from the same build."
        )),
        ClientError::HelperExited { exit_code } => failure_for_exit_code(exit_code),
        ClientError::PidMismatch { expected, actual } => {
            crate::elevation::client::session_failed(format!(
                "the process serving the pipe (pid {actual}) was not the one launched (pid {expected})"
            ))
        }
        other => crate::elevation::client::session_failed(other.to_string()),
    }
}

/// Map the helper's process exit code (`omnispace_helper::protocol::ErrorCode`)
/// onto the error the UI renders. `10` (`ProtocolMismatch`) and `14`
/// (`BadLaunchArguments`, which is also what a version-refusing command line
/// produces) both mean "this helper does not match this build" — the two
/// exit codes a mismatched install can produce depending on which check
/// caught it first.
pub fn failure_for_exit_code(exit_code: u32) -> AppError {
    match exit_code {
        10 | 14 => helper_mismatch(format!(
            "This build speaks protocol {}; the helper exited (code {exit_code}) before it \
             could answer. Reinstall OmniSpace so the application and its helper come from the \
             same build.",
            omnispace_helper::protocol::PROTOCOL_VERSION
        )),
        other => {
            crate::elevation::client::session_failed(format!("the helper exited with code {other}"))
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::domain::ScanProgress;

    #[derive(Default)]
    struct RecordingSink {
        records: Vec<FileRecord>,
        errors: Vec<ScanErrorRecord>,
    }

    impl ScanSink for RecordingSink {
        fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), AppError> {
            self.records.extend(batch);
            Ok(())
        }

        fn error(&mut self, error: ScanErrorRecord) -> Result<(), AppError> {
            self.errors.push(error);
            Ok(())
        }

        fn progress(&mut self, _progress: ScanProgress) -> Result<(), AppError> {
            Ok(())
        }
    }

    fn entry(name: &str, is_dir: bool, is_reparse: bool) -> DirEntry {
        DirEntry {
            name: name.into(),
            is_dir,
            is_reparse,
            size: if is_dir { 0 } else { 7 },
            modified_ms: Some(1_000),
        }
    }

    fn anchor(id: i64, depth: u32) -> Anchor {
        Anchor {
            node_id: NodeId(id),
            depth,
        }
    }

    #[test]
    fn the_elevated_id_base_leaves_room_the_walker_could_never_reach() {
        // The ordinary walker starts its own counter at 2 and would need
        // ~4.6e18 nodes to reach the elevated range.
        const _: () = assert!(ELEVATED_NODE_ID_BASE > 2);
        assert_eq!(ELEVATED_NODE_ID_BASE, 4_611_686_018_427_387_904);
    }

    #[test]
    fn ids_are_allocated_sequentially_starting_from_next_id() {
        let mut sink = RecordingSink::default();
        let mut graft = ScanGraft::new(
            &mut sink,
            r"C:\den",
            anchor(10, 3),
            ELEVATED_NODE_ID_BASE,
            HashMap::new(),
        );
        let root = graft.root();
        graft
            .entries(
                &root,
                vec![entry("a", true, false), entry("b", false, false)],
                false,
            )
            .unwrap();
        assert_eq!(sink.records[0].node_id, NodeId(ELEVATED_NODE_ID_BASE));
        assert_eq!(sink.records[1].node_id, NodeId(ELEVATED_NODE_ID_BASE + 1));
    }

    #[test]
    fn a_directory_entry_becomes_a_directory_record_with_depth_and_parent() {
        let mut sink = RecordingSink::default();
        let mut graft = ScanGraft::new(
            &mut sink,
            r"C:\den",
            anchor(10, 3),
            ELEVATED_NODE_ID_BASE,
            HashMap::new(),
        );
        let root = graft.root();
        let children = graft
            .entries(&root, vec![entry("sub", true, false)], false)
            .unwrap();
        assert_eq!(sink.records.len(), 1);
        let r = &sink.records[0];
        assert_eq!(r.object_type, ObjectType::Directory);
        assert_eq!(r.parent_id, Some(NodeId(10)));
        assert_eq!(r.depth, 4);
        assert_eq!(r.display_path, r"C:\den\sub");
        assert_eq!(
            children,
            vec![Child {
                name: "sub".into(),
                key: ELEVATED_NODE_ID_BASE as u64
            }]
        );
    }

    #[test]
    fn a_file_entry_becomes_a_file_record_and_is_never_descended_into() {
        let mut sink = RecordingSink::default();
        let mut graft = ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, HashMap::new());
        let root = graft.root();
        let children = graft
            .entries(&root, vec![entry("f.txt", false, false)], false)
            .unwrap();
        assert_eq!(sink.records[0].object_type, ObjectType::File);
        assert_eq!(sink.records[0].logical_size, 7);
        assert!(children.is_empty());
    }

    #[test]
    fn a_reparse_point_is_classified_as_such_even_when_marked_a_directory() {
        let mut sink = RecordingSink::default();
        let mut graft = ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, HashMap::new());
        let root = graft.root();
        let children = graft
            .entries(&root, vec![entry("link", true, true)], false)
            .unwrap();
        assert_eq!(sink.records[0].object_type, ObjectType::ReparsePoint);
        assert!(
            children.is_empty(),
            "a reparse point must never be queued for descent"
        );
    }

    #[test]
    fn entries_seen_counts_every_entry_the_helper_reported() {
        let mut sink = RecordingSink::default();
        let mut graft = ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, HashMap::new());
        let root = graft.root();
        graft
            .entries(
                &root,
                vec![entry("a", false, false), entry("b", false, false)],
                false,
            )
            .unwrap();
        assert_eq!(graft.entries_seen(), 2);
    }

    #[test]
    fn the_anchors_existing_children_are_skipped_but_still_counted() {
        let mut sink = RecordingSink::default();
        let mut existing = HashMap::new();
        existing.insert(
            "already-there".to_string(),
            ExistingChild {
                node_id: NodeId(11),
                is_directory: false,
            },
        );
        let mut graft = ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, existing);
        let root = graft.root();
        let children = graft
            .entries(
                &root,
                vec![
                    entry("already-there", true, false),
                    entry("new", true, false),
                ],
                false,
            )
            .unwrap();
        assert_eq!(
            graft.entries_seen(),
            2,
            "the helper reported both, so both count"
        );
        assert_eq!(sink.records.len(), 1, "only the new name is written");
        assert_eq!(sink.records[0].name, "new");
        assert_eq!(
            children.len(),
            1,
            "a duplicate whose existing row is not a directory is not queued for descent"
        );
        assert_eq!(children[0].name, "new");
    }

    #[test]
    fn a_duplicate_directory_under_the_anchor_is_still_queued_for_descent() {
        // The original scan's listing of "already-there" broke part-way
        // through, so it already has a row (and an id) but its subtree was
        // never read. The graft must not write a second row for it, but it
        // must still descend into it — reusing the existing id as the child
        // key — or that whole subtree stays silently unread forever with no
        // scan_errors row explaining the gap.
        let mut sink = RecordingSink::default();
        let mut existing = HashMap::new();
        existing.insert(
            "already-there".to_string(),
            ExistingChild {
                node_id: NodeId(999),
                is_directory: true,
            },
        );
        let mut graft = ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, existing);
        let root = graft.root();
        let children = graft
            .entries(
                &root,
                vec![
                    entry("already-there", true, false),
                    entry("new", true, false),
                ],
                false,
            )
            .unwrap();
        assert_eq!(
            sink.records.len(),
            1,
            "only the new name gets a row; the duplicate must not be re-inserted"
        );
        assert_eq!(sink.records[0].name, "new");
        assert_eq!(
            children.len(),
            2,
            "both directories must be queued for descent, including the duplicate"
        );
        let already_there = children
            .iter()
            .find(|c| c.name == "already-there")
            .expect("the duplicate directory must still be queued for descent");
        assert_eq!(
            already_there.key, 999,
            "descent must reuse the existing node's id, not allocate a new one"
        );
    }

    #[test]
    fn a_deeper_directory_never_dedups_even_with_a_repeated_name() {
        // Dedup only applies to the anchor's own listing; a directory this
        // walk discovered itself has no pre-existing children to collide
        // with even if the name happens to match the anchor's dedup set.
        let mut sink = RecordingSink::default();
        let mut existing = HashMap::new();
        existing.insert(
            "dup".to_string(),
            ExistingChild {
                node_id: NodeId(12),
                is_directory: true,
            },
        );
        let mut graft = ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, existing);
        let child = Dir {
            path: r"C:\den\sub".into(),
            key: 100,
            depth: 1,
        };
        graft
            .entries(&child, vec![entry("dup", false, false)], false)
            .unwrap();
        assert_eq!(sink.records.len(), 1);
    }

    #[test]
    fn a_refusal_becomes_an_error_row_with_the_matching_os_code() {
        for (code, expected) in [
            (RefusalCode::AccessDenied, Some(5)),
            (RefusalCode::NotFound, Some(2)),
            (RefusalCode::OutsideRoot, None),
            (RefusalCode::PathRejected, None),
        ] {
            let mut sink = RecordingSink::default();
            let mut graft =
                ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, HashMap::new());
            let root = graft.root();
            graft.refused(&root, code, "no").unwrap();
            assert_eq!(sink.errors[0].os_code, expected, "{code:?}");
            assert_eq!(sink.errors[0].phase, ELEVATED_PHASE);
            assert_eq!(sink.errors[0].node_id, Some(NodeId(10)));
        }
    }

    #[test]
    fn a_truncated_listing_gets_its_own_error_row() {
        let mut sink = RecordingSink::default();
        let mut graft = ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, HashMap::new());
        let root = graft.root();
        graft
            .entries(&root, vec![entry("a", false, false)], true)
            .unwrap();
        assert_eq!(
            sink.records.len(),
            1,
            "the entries received are still written"
        );
        assert_eq!(sink.errors.len(), 1);
        assert_eq!(sink.errors[0].os_code, None);
    }

    #[test]
    fn not_read_gets_its_own_error_row() {
        let mut sink = RecordingSink::default();
        let mut graft = ScanGraft::new(&mut sink, r"C:\den", anchor(10, 0), 100, HashMap::new());
        let root = graft.root();
        graft.not_read(&root, "budget exhausted").unwrap();
        assert_eq!(sink.errors[0].message, "budget exhausted");
        assert_eq!(sink.errors[0].phase, ELEVATED_PHASE);
    }

    #[test]
    fn failure_for_exit_code_10_and_14_are_the_helper_mismatch() {
        for code in [10, 14] {
            let err = failure_for_exit_code(code);
            assert_eq!(err.code, ELEVATION_HELPER_MISMATCH);
            assert_eq!(err.category, ErrorCategory::Internal);
            assert_eq!(
                err.message,
                "The privileged helper does not match this build."
            );
        }
    }

    #[test]
    fn other_exit_codes_are_a_generic_session_failure() {
        for code in [11, 12, 13, 15, 16, 1] {
            let err = failure_for_exit_code(code);
            assert_eq!(err.code, "ELEVATION_SESSION_FAILED");
        }
    }

    #[test]
    fn map_client_error_protocol_mismatch_is_the_helper_mismatch() {
        let err = map_client_error(ClientError::ProtocolMismatch { app: 3, helper: 2 });
        assert_eq!(err.code, ELEVATION_HELPER_MISMATCH);
        assert!(err.details.as_deref().unwrap().contains("protocol 3"));
        assert!(err.details.as_deref().unwrap().contains("2"));
    }

    #[test]
    fn map_client_error_pid_mismatch_names_both_pids() {
        let err = map_client_error(ClientError::PidMismatch {
            expected: 111,
            actual: 222,
        });
        assert_eq!(err.code, "ELEVATION_SESSION_FAILED");
        let details = err.details.unwrap();
        assert!(details.contains("111"));
        assert!(details.contains("222"));
    }

    #[test]
    fn map_client_error_helper_exited_delegates_to_failure_for_exit_code() {
        let err = map_client_error(ClientError::HelperExited { exit_code: 10 });
        assert_eq!(err.code, ELEVATION_HELPER_MISMATCH);
    }

    /// `elevation::graft` and `omnispace_helper::client` are separately
    /// compiled artefacts; this is the one place their join logic can be
    /// proven to agree.
    #[test]
    fn join_display_matches_the_helper_crates_join_child() {
        for (parent, name) in [
            (r"C:\", "Windows"),
            (r"C:\Windows", "System32"),
            (r"\\srv\share", "x"),
            (r"\\srv\share\", "x"),
        ] {
            assert_eq!(
                join_display(parent, name),
                omnispace_helper::client::join_child(parent, name),
                "{parent} + {name}"
            );
        }
    }
}
