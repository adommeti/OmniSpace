//! Typed operation plans, item resolution and preview (PRD FR-903).
//!
//! Resolution reads the scan database only. It never opens a source file and
//! never mutates anything: a preview is a question, not a promise. Whatever it
//! says is re-checked against the live filesystem immediately before every
//! mutation (see [`super::validate`]).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::{AppDirs, CatalogDb, ScanDb};
use crate::domain::{
    CollisionPolicy, DuplicateRunId, ItemIssue, NodeId, ObjectType, OperationId, OperationKind,
    ScanId,
};
use crate::error::{AppError, AppResult};

use super::identity::Revalidation;

/// Upper bound on one batch. Large enough for any realistic manual selection,
/// small enough that the journal rows and the preview stay bounded.
pub const MAX_ITEMS_PER_OPERATION: usize = 10_000;
/// Upper bound on the duplicate-group context a plan may carry: the number of
/// groups and the total refs across them. Each selected item belongs to at
/// most one group, so a plan within `MAX_ITEMS_PER_OPERATION` never needs
/// more; anything past it is a hostile or buggy client, and the plan is held
/// in `prepared` for the TTL (issue #68).
pub const MAX_GROUP_REFS_PER_OPERATION: usize = MAX_ITEMS_PER_OPERATION;
/// How many items the preview carries back to the UI. The rest are counted,
/// never shipped: the grid must not have to hold a whole batch to draw a
/// summary.
pub const PREVIEW_SAMPLE: usize = 200;

/// One selected object, addressed the only way the UI knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationItemRef {
    pub scan_id: ScanId,
    pub node_id: NodeId,
}

/// One duplicate group the selection touches (duplicates view only).
///
/// Carries which run's group this is and the selected refs that belong to
/// it, so the preview can say "every copy in k group(s) is selected". The
/// group's true member count is never sent by the client: the service reads
/// it from the run store (see [`super::service::OperationManager`]) after
/// resolving this plan's items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGroup {
    pub run_id: DuplicateRunId,
    pub group_id: i64,
    pub items: Vec<OperationItemRef>,
}

/// Identifies one duplicate group within its run: the key the service reads
/// true member counts by, and the key `fully_selected_groups` dedupes on.
pub type GroupKey = (DuplicateRunId, i64);

/// A complete, typed request. Everything the service needs to preview and then
/// execute the same operation twice over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationPlan {
    pub kind: OperationKind,
    pub items: Vec<OperationItemRef>,
    #[serde(default)]
    pub collision_policy: CollisionPolicy,
    /// Which UI affordance started this, for the journal (PRD FR-906).
    #[serde(default)]
    pub initiated_by: String,
    /// Duplicate groups the items came from; empty for every other view.
    #[serde(default)]
    pub groups: Vec<PlanGroup>,
}

impl OperationPlan {
    /// How many distinct duplicate groups in `self.groups` have every member
    /// inside `self.items`, using the true member counts the service already
    /// read from the run store.
    ///
    /// A group's refs that are not in `self.items` are simply ignored, so a
    /// stale selection cannot make a group look more complete than it is. A
    /// group whose key is absent from `member_counts`, or whose count is 0,
    /// never counts — `member_counts` is expected to hold every key this
    /// plan names (the service refuses the preview otherwise; see
    /// `OperationManager::group_member_counts`), so a missing key here is a
    /// caller bug, not a client lie. Two groups sharing the same
    /// `(run_id, group_id)` count once. TS twin: `fullySelectedGroups` in
    /// `src/lib/tauri/dto/operations.ts`.
    pub fn fully_selected_groups(&self, member_counts: &BTreeMap<GroupKey, u64>) -> u64 {
        fn key(i: &OperationItemRef) -> (&str, i64) {
            (i.scan_id.as_str(), i.node_id.0)
        }
        let selected: BTreeSet<(&str, i64)> = self.items.iter().map(key).collect();
        self.groups
            .iter()
            .filter_map(|g| {
                let count = *member_counts.get(&(g.run_id.clone(), g.group_id))?;
                if count == 0 {
                    return None;
                }
                let in_plan = g
                    .items
                    .iter()
                    .map(key)
                    .filter(|k| selected.contains(k))
                    .collect::<BTreeSet<_>>()
                    .len() as u64;
                (in_plan >= count).then(|| (g.run_id.clone(), g.group_id))
            })
            .collect::<BTreeSet<GroupKey>>()
            .len() as u64
    }

    pub fn validated(self) -> AppResult<Self> {
        if self.items.is_empty() {
            return Err(AppError::validation(
                "NO_OPERATION_ITEMS",
                "Select at least one item",
            ));
        }
        if self.items.len() > MAX_ITEMS_PER_OPERATION {
            return Err(AppError::validation(
                "TOO_MANY_OPERATION_ITEMS",
                format!("At most {MAX_ITEMS_PER_OPERATION} items in one operation"),
            ));
        }
        let group_refs: usize = self.groups.iter().map(|g| g.items.len()).sum();
        if self.groups.len() > MAX_GROUP_REFS_PER_OPERATION
            || group_refs > MAX_GROUP_REFS_PER_OPERATION
        {
            return Err(AppError::validation(
                "TOO_MANY_OPERATION_GROUPS",
                format!(
                    "At most {MAX_GROUP_REFS_PER_OPERATION} duplicate group members in one operation"
                ),
            ));
        }
        for group in &self.groups {
            crate::db::paths::validate_duplicate_run_id(&group.run_id)?;
        }
        let mut seen = BTreeSet::new();
        for item in &self.items {
            if !seen.insert((item.scan_id.as_str(), item.node_id.0)) {
                return Err(AppError::validation(
                    "OPERATION_ITEM_REPEATED",
                    "The same item appears twice in one operation",
                ));
            }
        }
        match &self.kind {
            OperationKind::Rename { new_name } => {
                if self.items.len() != 1 {
                    return Err(AppError::validation(
                        "RENAME_NEEDS_ONE_ITEM",
                        "Rename applies to a single item",
                    ));
                }
                validate_file_name(new_name)?;
            }
            OperationKind::Copy { destination }
            | OperationKind::Move { destination }
            | OperationKind::ArchiveZip { destination } => validate_destination(destination)?,
            OperationKind::Quarantine { quarantine_root } => {
                validate_destination(quarantine_root)?;
            }
            OperationKind::Recycle | OperationKind::PermanentDelete => {}
        }
        Ok(self)
    }
}

/// A name the user typed, checked before it reaches the filesystem.
fn validate_file_name(name: &str) -> AppResult<()> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(AppError::validation("INVALID_NAME", "Enter a name"));
    }
    if trimmed == "." || trimmed == ".." {
        return Err(AppError::validation("INVALID_NAME", "Enter a real name"));
    }
    // Windows' own invalid set, applied everywhere so a name created on one
    // platform is not rejected by the other.
    if trimmed.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err(AppError::validation(
            "INVALID_NAME",
            "A name cannot contain \\ / : * ? \" < > |",
        ));
    }
    if trimmed.chars().any(|c| (c as u32) < 0x20) {
        return Err(AppError::validation(
            "INVALID_NAME",
            "A name cannot contain control characters",
        ));
    }
    Ok(())
}

fn validate_destination(destination: &str) -> AppResult<()> {
    if destination.trim().is_empty() {
        return Err(AppError::validation(
            "NO_DESTINATION",
            "Choose a destination",
        ));
    }
    if destination.contains('\0') {
        return Err(AppError::validation(
            "INVALID_DESTINATION",
            "The destination path is not a valid path",
        ));
    }
    let path = Path::new(destination);
    if !path.is_absolute() && !destination.starts_with("\\\\") {
        return Err(AppError::validation(
            "INVALID_DESTINATION",
            "The destination must be a full path",
        ));
    }
    if path.components().any(|c| c.as_os_str() == "..") {
        return Err(AppError::validation(
            "INVALID_DESTINATION",
            "The destination must not contain ..",
        ));
    }
    Ok(())
}

/// One item, resolved against the scan that indexed it. `source` is the form
/// used for IO (long-path on Windows); `display_path` is what the user saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedItem {
    pub scan_id: ScanId,
    pub node_id: NodeId,
    pub name: String,
    pub display_path: String,
    pub source: PathBuf,
    pub object_type: ObjectType,
    /// Logical size the scan recorded. Directories carry their own row size,
    /// which is 0; the preview reports subtree bytes separately.
    pub size: u64,
    pub modified_at: Option<i64>,
    pub identity: Option<Vec<u8>>,
    /// Path this item is written to, already collision-resolved for preview.
    pub destination: Option<PathBuf>,
    pub destination_display: Option<String>,
    /// Relative path under the scan root; the quarantine and archive layouts.
    pub relative: String,
    /// What resolution already noticed. Never a reason to proceed silently.
    pub issue: Option<ItemIssue>,
}

/// One row of the preview list. A bounded sample, not the batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewItem {
    pub scan_id: ScanId,
    pub node_id: NodeId,
    pub display_path: String,
    pub destination_path: Option<String>,
    pub size: u64,
    pub is_directory: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<ItemIssue>,
}

/// How much of this operation can be undone through OmniSpace or the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Recoverability {
    /// Nothing is removed.
    NothingRemoved,
    /// The OS keeps a copy the user can restore (Recycle Bin).
    OsRecycleBin,
    /// The object still exists, somewhere else.
    MovedElsewhere,
    /// Gone.
    NotRecoverable,
}

/// Everything the confirmation UI needs, and nothing it would have to fetch a
/// whole batch to compute (PRD FR-903, UX_SPEC §12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationPreview {
    pub operation_id: OperationId,
    pub kind: OperationKind,
    pub collision_policy: CollisionPolicy,
    pub item_count: u64,
    pub directory_count: u64,
    pub total_bytes: u64,
    /// Human summary of where the items come from.
    pub source_summary: String,
    pub destination: Option<String>,
    pub collisions: u64,
    pub missing: u64,
    pub unsupported: u64,
    pub recoverability: Recoverability,
    /// Which comparison runs immediately before each item is touched. Weaker
    /// off Windows, and the confirmation says so rather than implying the
    /// strong one (issue #10).
    pub revalidation: Revalidation,
    /// Destination or sources live on a network target.
    pub network: bool,
    /// Safe, displayable notes. Never a reason to skip confirmation.
    pub warnings: Vec<String>,
    pub items: Vec<PreviewItem>,
    /// Scans this operation invalidates once it runs.
    pub scan_ids: Vec<ScanId>,
}

/// Resolve every item against the scan database that indexed it.
///
/// Refuses unknown scans and unknown nodes rather than silently dropping them:
/// an operation that quietly loses an item is worse than one that will not run.
pub fn resolve_items(
    dirs: &AppDirs,
    catalog: &CatalogDb,
    plan: &OperationPlan,
) -> AppResult<Vec<ResolvedItem>> {
    let mut by_scan: Vec<(ScanId, Vec<NodeId>)> = Vec::new();
    for item in &plan.items {
        match by_scan.iter_mut().find(|(id, _)| *id == item.scan_id) {
            Some((_, nodes)) => nodes.push(item.node_id),
            None => by_scan.push((item.scan_id.clone(), vec![item.node_id])),
        }
    }
    let mut out = Vec::with_capacity(plan.items.len());
    for (scan_id, nodes) in by_scan {
        let row = catalog.get_scan(&scan_id)?.ok_or_else(|| {
            AppError::validation("SCAN_NOT_FOUND", "No such scan").with_details(scan_id.to_string())
        })?;
        let db = ScanDb::open_read_only(dirs.scan_db(&scan_id)?)?;
        let meta = db.metadata()?;
        let network = matches!(
            row.target_kind,
            crate::domain::TargetKind::UncPath | crate::domain::TargetKind::MappedDrive
        );
        let _ = network;
        for node_id in nodes {
            out.push(read_node(&db, &scan_id, node_id, &meta)?);
        }
    }
    Ok(out)
}

fn read_node(
    db: &ScanDb,
    scan_id: &ScanId,
    node_id: NodeId,
    meta: &crate::domain::ScanMetadata,
) -> AppResult<ResolvedItem> {
    let mut stmt = db.connection().prepare(
        "SELECT name, display_path, object_type, logical_size, modified_at, file_identity
         FROM nodes WHERE id = ?1",
    )?;
    let mut rows = stmt.query([node_id.0])?;
    let row = rows.next()?.ok_or_else(|| {
        AppError::validation("NODE_NOT_FOUND", "That item is not in this scan")
            .with_details(node_id.to_string())
    })?;
    let name: String = row.get(0)?;
    // The one place a scan database's `name` column becomes something this
    // process joins onto a user-chosen destination. Checked here rather than at
    // each join so no future operation kind can reintroduce the escape.
    if !is_safe_indexed_name(&name) {
        return Err(AppError::validation(
            "UNSAFE_INDEXED_NAME",
            "This scan holds an item whose recorded name is not a plain file name, so \
             OmniSpace will not build a destination path from it.",
        )
        .with_details(format!("node {} name {name:?}", node_id.0)));
    }
    let display_path: String = row.get(1)?;
    let object_type = ObjectType::from_db(row.get(2)?);
    let size = row.get::<_, i64>(3)?.max(0) as u64;
    let modified_at: Option<i64> = row.get(4)?;
    let identity: Option<Vec<u8>> = row.get(5)?;
    let source = internal_path(
        &meta.root_display_path,
        &meta.root_internal_path,
        &display_path,
    );
    let relative = relative_to_root(&meta.root_display_path, &display_path);
    Ok(ResolvedItem {
        scan_id: scan_id.clone(),
        node_id,
        name,
        display_path,
        source: PathBuf::from(source),
        object_type,
        size,
        modified_at,
        identity,
        destination: None,
        destination_display: None,
        relative,
        issue: None,
    })
}

/// Rebuild the IO form of a path from the root pair the scan recorded. On
/// Windows that restores the `\\?\` prefix; where the two roots are equal
/// (the mock scanner, POSIX test trees) the display path is already the path.
pub fn internal_path(root_display: &str, root_internal: &str, display_path: &str) -> String {
    if root_display == root_internal {
        return display_path.to_string();
    }
    match display_path.strip_prefix(root_display) {
        Some(suffix) => format!("{root_internal}{suffix}"),
        None => display_path.to_string(),
    }
}

/// `C:\data\a\b.txt` under root `C:\data` → `a\b.txt`. Used by the quarantine
/// layout and the archive entry names, both of which must preserve structure.
pub fn relative_to_root(root_display: &str, display_path: &str) -> String {
    let trimmed = root_display.trim_end_matches(['\\', '/']);
    match display_path.strip_prefix(trimmed) {
        Some(rest) => rest.trim_start_matches(['\\', '/']).to_string(),
        None => display_path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(display_path)
            .to_string(),
    }
}

/// Whether a name out of the scan database can only ever name a *child* of a
/// folder it is joined onto.
///
/// `sanitise_relative` already guards the path *between* the scan root and an
/// item; this guards the item's own `name` column, which is what
/// `assign_destinations` joins onto a user-chosen destination. The two are
/// separate inputs and only one of them was being checked.
///
/// Why this is not [`validate_file_name`]: that one is the rule for a name a
/// *user typed*, and it also bans `* ? " < > |`, which are legal on POSIX and
/// would refuse a legitimate file on a developer scan. The rule here is
/// narrower and is exactly the escape surface —
///
/// * empty, `.`, `..` — climb out or name the parent;
/// * `/` and `\\` — both are separators on Windows, and this code cannot know
///   which platform wrote the row, so neither is ever a name character
///   (the same discipline as `elevation::launch`);
/// * `:` — `Path::join` replaces the whole base when the joined path carries a
///   drive prefix, so `C:evil` escapes even without a separator; it is also
///   the alternate-data-stream separator;
/// * NUL — truncates the path at the syscall boundary.
///
/// A scan this build produced can never contain one: Win32 directory entries
/// cannot hold a separator, a colon or a NUL, and `.`/`..` are filtered by
/// [`crate::scan::windows::metadata::RawEntry::is_dot_entry`]. A row that does
/// contain one came from somewhere else — an imported `.omniscan` package is
/// the supported way for a scan database written by another machine to reach
/// this one.
pub fn is_safe_indexed_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', ':', '\0'])
}

/// A relative path with every traversal component removed, `/`-separated.
///
/// The quarantine layout rebuilds a path out of scan data. Scan data comes
/// from the filesystem, which means it is input: a component that climbs out
/// of the destination is dropped, not honoured.
pub fn sanitise_relative(relative: &str) -> String {
    relative
        .replace('\\', "/")
        .split('/')
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect::<Vec<_>>()
        .join("/")
}

/// UTC calendar date and clock time from unix milliseconds.
///
/// The standard era-based civil-from-days shift. Two callers need it: the
/// dated quarantine layout in ARCHITECTURE.md §16, and ZIP entry timestamps,
/// whose format is a calendar date rather than an epoch offset. Neither is
/// worth a date-time dependency.
pub fn utc_civil(unix_ms: i64) -> (i64, u32, u32, u32, u32, u32) {
    let days = unix_ms.div_euclid(86_400_000);
    let ms_of_day = unix_ms.rem_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let seconds = ms_of_day / 1_000;
    (
        y,
        m as u32,
        d as u32,
        (seconds / 3_600) as u32,
        ((seconds / 60) % 60) as u32,
        (seconds % 60) as u32,
    )
}

/// `2026-08-16` from unix milliseconds, UTC.
pub fn utc_date(unix_ms: i64) -> String {
    let (y, m, d, ..) = utc_civil(unix_ms);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Ids are opaque and only ever produced here.
pub fn new_operation_id(counter: u64, now_ms: i64) -> OperationId {
    OperationId::new(format!("op-{now_ms:x}-{:03x}", counter & 0xfff))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn plan(kind: OperationKind, items: usize) -> OperationPlan {
        OperationPlan {
            kind,
            items: (0..items)
                .map(|i| OperationItemRef {
                    scan_id: ScanId::new("scan-1"),
                    node_id: NodeId(i as i64 + 1),
                })
                .collect(),
            collision_policy: CollisionPolicy::Skip,
            initiated_by: "test".into(),
            groups: Vec::new(),
        }
    }

    fn refs(scan: &str, ids: &[i64]) -> Vec<OperationItemRef> {
        ids.iter()
            .map(|id| OperationItemRef {
                scan_id: ScanId::new(scan),
                node_id: NodeId(*id),
            })
            .collect()
    }

    fn run(id: &str) -> DuplicateRunId {
        DuplicateRunId::new(id)
    }

    #[test]
    fn counts_groups_whose_every_member_is_in_the_plan() {
        let mut plan = plan(OperationKind::PermanentDelete, 4); // scan-1, nodes 1..=4
        plan.groups = vec![
            // every member selected
            PlanGroup {
                run_id: run("run-1"),
                group_id: 10,
                items: refs("scan-1", &[1, 2]),
            },
            // two of three selected
            PlanGroup {
                run_id: run("run-1"),
                group_id: 11,
                items: refs("scan-1", &[3, 4]),
            },
            // claims two selected, but node 9 is not in the plan: not fully selected
            PlanGroup {
                run_id: run("run-1"),
                group_id: 12,
                items: refs("scan-1", &[4, 9]),
            },
            // degenerate group is never "fully selected"
            PlanGroup {
                run_id: run("run-1"),
                group_id: 13,
                items: Vec::new(),
            },
            // same node ids, but a different scan: never matches this plan's items
            PlanGroup {
                run_id: run("run-1"),
                group_id: 14,
                items: refs("scan-2", &[1, 2]),
            },
            // the same ref listed twice does not inflate the count past 1
            PlanGroup {
                run_id: run("run-1"),
                group_id: 15,
                items: refs("scan-1", &[1, 1]),
            },
        ];
        let counts: BTreeMap<GroupKey, u64> = BTreeMap::from([
            ((run("run-1"), 10), 2),
            ((run("run-1"), 11), 3),
            ((run("run-1"), 12), 2),
            ((run("run-1"), 13), 0),
            ((run("run-1"), 14), 2),
            ((run("run-1"), 15), 2),
        ]);
        assert_eq!(plan.fully_selected_groups(&counts), 1);

        plan.groups.clear();
        assert_eq!(plan.fully_selected_groups(&counts), 0);

        // Two entries under the same group_id, both fully selected: counted once.
        plan.groups = vec![
            PlanGroup {
                run_id: run("run-1"),
                group_id: 20,
                items: refs("scan-1", &[1]),
            },
            PlanGroup {
                run_id: run("run-1"),
                group_id: 20,
                items: refs("scan-1", &[2]),
            },
        ];
        let one_each: BTreeMap<GroupKey, u64> = BTreeMap::from([((run("run-1"), 20), 1)]);
        assert_eq!(plan.fully_selected_groups(&one_each), 1);

        // Same group_id under two different runs: each run counts separately.
        plan.groups = vec![
            PlanGroup {
                run_id: run("run-1"),
                group_id: 20,
                items: refs("scan-1", &[1]),
            },
            PlanGroup {
                run_id: run("run-2"),
                group_id: 20,
                items: refs("scan-1", &[2]),
            },
        ];
        let per_run: BTreeMap<GroupKey, u64> =
            BTreeMap::from([((run("run-1"), 20), 1), ((run("run-2"), 20), 1)]);
        assert_eq!(plan.fully_selected_groups(&per_run), 2);

        // A group whose key is absent from the counts never counts.
        plan.groups = vec![PlanGroup {
            run_id: run("run-3"),
            group_id: 30,
            items: refs("scan-1", &[1]),
        }];
        assert_eq!(plan.fully_selected_groups(&BTreeMap::new()), 0);
    }

    #[test]
    fn an_oversized_group_payload_is_refused() {
        let mut too_many_groups = plan(OperationKind::Recycle, 1);
        too_many_groups.groups = (0..=MAX_GROUP_REFS_PER_OPERATION as i64)
            .map(|i| PlanGroup {
                run_id: run("run-1"),
                group_id: i,
                items: Vec::new(),
            })
            .collect();
        assert_eq!(
            too_many_groups.validated().unwrap_err().code,
            "TOO_MANY_OPERATION_GROUPS"
        );

        let ids: Vec<i64> = (1..=MAX_GROUP_REFS_PER_OPERATION as i64 + 1).collect();
        let mut too_many_refs = plan(OperationKind::Recycle, 1);
        too_many_refs.groups = vec![PlanGroup {
            run_id: run("run-1"),
            group_id: 1,
            items: refs("scan-1", &ids),
        }];
        let err = too_many_refs.validated().unwrap_err();
        assert_eq!(err.code, "TOO_MANY_OPERATION_GROUPS");
        assert_eq!(
            err.message,
            "At most 10000 duplicate group members in one operation"
        );

        let ok_ids: Vec<i64> = (1..=MAX_GROUP_REFS_PER_OPERATION as i64).collect();
        let mut within_cap = plan(OperationKind::Recycle, 1);
        within_cap.groups = vec![PlanGroup {
            run_id: run("run-1"),
            group_id: 1,
            items: refs("scan-1", &ok_ids),
        }];
        assert!(within_cap.validated().is_ok());
    }

    #[test]
    fn a_group_with_a_malformed_run_id_is_refused() {
        let mut p = plan(OperationKind::Recycle, 1);
        p.groups = vec![PlanGroup {
            run_id: run("../x"),
            group_id: 1,
            items: refs("scan-1", &[1]),
        }];
        assert_eq!(p.validated().unwrap_err().code, "INVALID_DUPLICATE_RUN_ID");
    }

    #[test]
    fn an_empty_or_repeated_selection_is_refused() {
        let empty = plan(OperationKind::Recycle, 0);
        assert_eq!(empty.validated().unwrap_err().code, "NO_OPERATION_ITEMS");

        let mut repeated = plan(OperationKind::Recycle, 1);
        repeated.items.push(repeated.items[0].clone());
        assert_eq!(
            repeated.validated().unwrap_err().code,
            "OPERATION_ITEM_REPEATED"
        );
    }

    #[test]
    fn rename_takes_one_item_and_a_name_that_is_only_a_name() {
        let many = plan(
            OperationKind::Rename {
                new_name: "ok.txt".into(),
            },
            2,
        );
        assert_eq!(many.validated().unwrap_err().code, "RENAME_NEEDS_ONE_ITEM");

        for bad in ["", "  ", "..", "a/b", "a\\b", "c:name", "wat?"] {
            let p = plan(
                OperationKind::Rename {
                    new_name: bad.into(),
                },
                1,
            );
            assert_eq!(p.validated().unwrap_err().code, "INVALID_NAME", "{bad}");
        }
        assert!(plan(
            OperationKind::Rename {
                new_name: "renamed.txt".into()
            },
            1
        )
        .validated()
        .is_ok());
    }

    #[test]
    fn a_destination_must_be_a_full_path_without_traversal() {
        for bad in ["", "relative\\path", "C:\\ok\\..\\escape"] {
            let p = plan(
                OperationKind::Copy {
                    destination: bad.into(),
                },
                1,
            );
            assert!(p.validated().is_err(), "{bad}");
        }
        let unc = plan(
            OperationKind::Quarantine {
                quarantine_root: "\\\\server\\share\\.omnispace-quarantine".into(),
            },
            1,
        );
        assert!(unc.validated().is_ok());
    }

    #[test]
    fn relative_paths_survive_both_separators() {
        assert_eq!(
            relative_to_root("C:\\data", "C:\\data\\a\\b.txt"),
            "a\\b.txt"
        );
        assert_eq!(relative_to_root("C:\\data\\", "C:\\data\\b.txt"), "b.txt");
        assert_eq!(relative_to_root("/tmp/x", "/tmp/x/a/b.txt"), "a/b.txt");
        // Outside the root: keep the leaf rather than inventing a structure.
        assert_eq!(relative_to_root("C:\\data", "D:\\other\\b.txt"), "b.txt");
    }

    #[test]
    fn internal_paths_are_rebuilt_from_the_recorded_root_pair() {
        assert_eq!(
            internal_path("C:\\data", "\\\\?\\C:\\data", "C:\\data\\a.txt"),
            "\\\\?\\C:\\data\\a.txt"
        );
        // Mock/POSIX scans record the same root twice; nothing to rewrite.
        assert_eq!(internal_path("/tmp/x", "/tmp/x", "/tmp/x/a"), "/tmp/x/a");
    }

    #[test]
    fn relative_paths_lose_every_traversal_component() {
        assert_eq!(sanitise_relative("a\\b\\c.txt"), "a/b/c.txt");
        assert_eq!(sanitise_relative("..\\..\\etc\\passwd"), "etc/passwd");
        assert_eq!(sanitise_relative("./a//b"), "a/b");
        assert_eq!(sanitise_relative(""), "");
    }

    #[test]
    fn an_indexed_name_that_could_escape_a_destination_is_refused() {
        for good in ["report.txt", "a b.txt", "Ünïcode", "...", "..a", "a..", "-"] {
            assert!(is_safe_indexed_name(good), "{good:?} is a plain file name");
        }
        for bad in [
            "",
            ".",
            "..",
            "../escaped.txt",
            "..\\escaped.txt",
            "sub/child.txt",
            "sub\\child.txt",
            // `Path::join` throws the base away when the joined path carries a
            // drive prefix, so a colon escapes with no separator at all.
            "C:evil.exe",
            "C:\\Windows\\evil.exe",
            "name:stream",
            "nul\0byte",
        ] {
            assert!(
                !is_safe_indexed_name(bad),
                "{bad:?} can name something other than a child of the destination"
            );
        }
    }

    /// The rule is narrower than [`validate_file_name`] on purpose: those extra
    /// characters are legal on POSIX and cannot escape a destination, so
    /// applying the typed-name rule to database rows would refuse legitimate
    /// files on a developer scan without closing anything.
    #[test]
    fn the_indexed_name_rule_is_narrower_than_the_typed_name_rule() {
        for legal_on_posix in ["a*b", "a?b", "a\"b", "a<b", "a>b", "a|b"] {
            assert!(is_safe_indexed_name(legal_on_posix));
            assert!(validate_file_name(legal_on_posix).is_err());
        }
    }

    #[test]
    fn civil_time_carries_the_clock_as_well_as_the_date() {
        // 2026-02-16T12:34:56Z
        assert_eq!(utc_civil(1_771_245_296_000), (2026, 2, 16, 12, 34, 56));
        assert_eq!(utc_civil(0), (1970, 1, 1, 0, 0, 0));
    }

    #[test]
    fn dates_are_utc_civil_dates() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(1_771_200_000_000), "2026-02-16");
        // Before the epoch still floors correctly rather than truncating to 0.
        assert_eq!(utc_date(-1), "1969-12-31");
    }
}
