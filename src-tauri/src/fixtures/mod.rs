//! Deterministic synthetic scan fixtures (TEST_STRATEGY.md §3–4).
//!
//! `FixtureSpec` describes a tree; [`generate`] streams `FileRecord`s into any
//! [`ScanSink`] in bounded batches, so a 2,000,000-row database can be built
//! without touching the filesystem or holding rows in memory (only the
//! directory list is retained, which is a small fraction of the rows).
//! [`FixtureScanner`] adapts the same generator to the `Scanner` trait.
//!
//! [`bench`] holds the shared benchmark harness — the single seed, batch size
//! and cache location that all three 2M-row benchmarks agree on, plus the
//! sampling/percentile and reporting plumbing they share. [`bench_compare`]
//! compares two of its reports and flags p50 regressions.

pub mod bench;
pub mod bench_compare;

use crate::domain::{
    FileRecord, NodeId, ObjectType, ScanControl, ScanErrorRecord, ScanOptions, ScanPhase,
    ScanProgress, ScanTarget,
};
use crate::error::AppError;
use crate::scan::{ScanFailure, ScanOutcome, ScanSink, Scanner};

const DAY_MS: i64 = 86_400_000;
const CLUSTER: u64 = 4_096;
/// Windows junction reparse tag (IO_REPARSE_TAG_MOUNT_POINT).
const JUNCTION_TAG: u32 = 0xA000_0003;

/// Weighted extension table: (extension, weight, typical size exponent).
const EXTENSIONS: &[(&str, u32, u32)] = &[
    ("txt", 12, 12),
    ("log", 10, 18),
    ("docx", 8, 16),
    ("xlsx", 6, 17),
    ("pdf", 8, 20),
    ("jpg", 10, 21),
    ("png", 6, 19),
    ("mp4", 3, 28),
    ("iso", 1, 31),
    ("zip", 4, 24),
    ("dll", 6, 19),
    ("exe", 3, 21),
    ("json", 6, 11),
    ("csv", 4, 17),
    ("bak", 2, 26),
    ("tmp", 3, 13),
    ("pst", 1, 30),
    ("", 7, 14),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixtureSpec {
    pub seed: u64,
    /// Display root, e.g. `D:\Data`.
    pub root_display_path: String,
    /// Directories excluding the root.
    pub directories: u32,
    pub files: u64,
    pub max_depth: u32,
    /// Owner SIDs assigned round-robin-with-jitter; empty = owner not collected.
    pub owners: Vec<String>,
    /// Emit allocated sizes (cluster-rounded). `false` = every file unknown.
    pub allocated_available: bool,
    /// Per-mille of files whose allocated size is unknown even when available.
    pub allocated_unknown_permille: u32,
    /// Access-denied style errors attached to random directories.
    pub denied_directories: u32,
    /// Path-not-found errors with no node attached.
    pub detached_errors: u32,
    /// Every Nth directory becomes a junction reparse point (0 = none).
    pub junction_every: u32,
    /// Reference "now" for modification ages (unix ms).
    pub now: i64,
}

impl FixtureSpec {
    /// A tiny tree (well under 1k objects) for unit tests.
    pub fn tiny(seed: u64) -> Self {
        Self {
            seed,
            root_display_path: "D:\\Data".into(),
            directories: 40,
            files: 400,
            max_depth: 5,
            owners: vec![
                "S-1-5-21-1-1-1-1001".into(),
                "S-1-5-21-1-1-1-1002".into(),
                "S-1-5-18".into(),
            ],
            allocated_available: true,
            allocated_unknown_permille: 20,
            denied_directories: 3,
            detached_errors: 1,
            junction_every: 17,
            now: 1_760_000_000_000,
        }
    }

    /// 100k rows.
    pub fn medium(seed: u64) -> Self {
        Self {
            directories: 4_000,
            files: 96_000,
            max_depth: 9,
            denied_directories: 40,
            detached_errors: 5,
            junction_every: 500,
            ..Self::tiny(seed)
        }
    }

    /// 2,000,000 rows for query benchmarks. Never checked into git.
    pub fn large(seed: u64) -> Self {
        Self {
            directories: 80_000,
            files: 1_920_000,
            max_depth: 14,
            denied_directories: 400,
            detached_errors: 50,
            junction_every: 2_000,
            owners: (0..40)
                .map(|i| format!("S-1-5-21-1-1-1-{}", 1000 + i))
                .collect(),
            ..Self::tiny(seed)
        }
    }

    pub fn total_rows(&self) -> u64 {
        1 + u64::from(self.directories) + self.files
    }
}

/// Expected totals, computed while generating so tests can verify queries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FixtureManifest {
    pub file_count: u64,
    pub folder_count: u64,
    pub reparse_count: u64,
    pub logical_bytes: u64,
    pub allocated_bytes_known: u64,
    pub allocated_unknown_count: u64,
    pub error_count: u64,
    pub max_depth: u32,
    pub last_node_id: i64,
}

/// xorshift64* — tiny, deterministic, good enough for fixtures.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `0..n` (n > 0).
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }

    pub fn chance(&mut self, permille: u32) -> bool {
        self.below(1000) < u64::from(permille)
    }
}

struct Dir {
    id: i64,
    depth: u32,
    path: String,
    is_junction: bool,
}

/// Stream the fixture into `sink`. Returns the manifest of what was emitted.
pub fn generate(
    spec: &FixtureSpec,
    sink: &mut dyn ScanSink,
    batch_size: usize,
    control: &ScanControl,
) -> Result<FixtureManifest, ScanFailure> {
    let batch_size = batch_size.max(1);
    let mut rng = Rng::new(spec.seed);
    let mut manifest = FixtureManifest::default();
    let mut batch: Vec<FileRecord> = Vec::with_capacity(batch_size);
    let mut progress = ScanProgress {
        phase: ScanPhase::Enumerating,
        files_seen: 0,
        folders_seen: 0,
        logical_bytes: 0,
        allocated_bytes: 0,
        records_committed: 0,
        errors: 0,
        enriched_nodes: 0,
        current_path: None,
    };

    let flush = |batch: &mut Vec<FileRecord>,
                 sink: &mut dyn ScanSink,
                 progress: &mut ScanProgress|
     -> Result<(), ScanFailure> {
        if batch.is_empty() {
            return Ok(());
        }
        progress.records_committed += batch.len() as u64;
        progress.current_path = batch.last().map(|r| r.display_path.clone());
        sink.records(std::mem::take(batch))
            .map_err(ScanFailure::Sink)?;
        sink.progress(progress.clone()).map_err(ScanFailure::Sink)?;
        Ok(())
    };

    // ---- directories (BFS-ish: parents always precede children) ----------
    let mut dirs: Vec<Dir> = Vec::with_capacity(spec.directories as usize + 1);
    let root = FileRecord {
        node_id: NodeId(1),
        parent_id: None,
        depth: 0,
        name: spec.root_display_path.clone(),
        display_path: spec.root_display_path.clone(),
        object_type: ObjectType::Directory,
        logical_size: 0,
        allocated_size: None,
        created_at: Some(spec.now - 1_200 * DAY_MS),
        modified_at: Some(spec.now - DAY_MS),
        attributes: Some(0x10),
        reparse_tag: None,
        owner_sid: spec.owners.first().cloned(),
        file_identity: None,
        hard_link_count: None,
    };
    dirs.push(Dir {
        id: 1,
        depth: 0,
        path: spec.root_display_path.clone(),
        is_junction: false,
    });
    manifest.folder_count += 1;
    progress.folders_seen += 1;
    batch.push(root);

    let mut next_id: i64 = 2;
    for i in 0..spec.directories {
        // Directory/file boundary: also the pause point (nothing is held open).
        if !control.wait_while_paused() {
            return Err(ScanFailure::Cancelled);
        }
        // Prefer recent directories so the tree grows deep, but keep it bushy.
        let parent_idx = if dirs.len() > 8 && rng.chance(600) {
            dirs.len() - 1 - rng.below(8) as usize
        } else {
            rng.below(dirs.len() as u64) as usize
        };
        let (parent_id, parent_depth, parent_path, parent_junction) = {
            let p = &dirs[parent_idx];
            (p.id, p.depth, p.path.clone(), p.is_junction)
        };
        if parent_depth + 1 > spec.max_depth || parent_junction {
            // Fall back to root when the chosen parent is too deep or a junction.
            let p = &dirs[0];
            let (pid, ppath) = (p.id, p.path.clone());
            push_dir(
                spec,
                &mut rng,
                &mut dirs,
                &mut batch,
                &mut manifest,
                &mut progress,
                next_id,
                pid,
                1,
                &ppath,
                i,
            );
        } else {
            push_dir(
                spec,
                &mut rng,
                &mut dirs,
                &mut batch,
                &mut manifest,
                &mut progress,
                next_id,
                parent_id,
                parent_depth + 1,
                &parent_path,
                i,
            );
        }
        next_id += 1;
        if batch.len() >= batch_size {
            flush(&mut batch, sink, &mut progress)?;
        }
    }

    // ---- files -------------------------------------------------------------
    let real_dirs: Vec<usize> = dirs
        .iter()
        .enumerate()
        .filter(|(_, d)| !d.is_junction)
        .map(|(i, _)| i)
        .collect();
    for i in 0..spec.files {
        // Directory/file boundary: also the pause point (nothing is held open).
        if !control.wait_while_paused() {
            return Err(ScanFailure::Cancelled);
        }
        let dir = &dirs[real_dirs[rng.below(real_dirs.len() as u64) as usize]];
        let (ext, _, exp) = EXTENSIONS[weighted_index(&mut rng)];
        let name = file_name(&mut rng, i, ext);
        let logical = if rng.chance(20) {
            0
        } else {
            log_uniform(&mut rng, exp)
        };
        let allocated = if !spec.allocated_available || rng.chance(spec.allocated_unknown_permille)
        {
            None
        } else {
            Some(logical.div_ceil(CLUSTER) * CLUSTER)
        };
        let age_days = age_days(&mut rng);
        let modified_at = spec.now - age_days * DAY_MS - rng.below(DAY_MS as u64) as i64;
        let created_at = modified_at - rng.below(400) as i64 * DAY_MS;
        let owner = pick_owner(&mut rng, &spec.owners);
        manifest.file_count += 1;
        manifest.logical_bytes += logical;
        match allocated {
            Some(a) => manifest.allocated_bytes_known += a,
            None => manifest.allocated_unknown_count += 1,
        }
        progress.files_seen += 1;
        progress.logical_bytes += logical;
        progress.allocated_bytes += allocated.unwrap_or(0);
        batch.push(FileRecord {
            node_id: NodeId(next_id),
            parent_id: Some(NodeId(dir.id)),
            depth: dir.depth + 1,
            display_path: format!("{}\\{}", dir.path, name),
            name,
            object_type: ObjectType::File,
            logical_size: logical,
            allocated_size: allocated,
            created_at: Some(created_at),
            modified_at: Some(modified_at),
            attributes: Some(0x20),
            reparse_tag: None,
            owner_sid: owner,
            file_identity: None,
            hard_link_count: Some(1),
        });
        manifest.max_depth = manifest.max_depth.max(dir.depth + 1);
        next_id += 1;
        if batch.len() >= batch_size {
            flush(&mut batch, sink, &mut progress)?;
        }
    }
    flush(&mut batch, sink, &mut progress)?;
    manifest.last_node_id = next_id - 1;

    // ---- errors ------------------------------------------------------------
    for _ in 0..spec.denied_directories {
        let dir = &dirs[1 + rng.below((dirs.len() - 1).max(1) as u64) as usize];
        manifest.error_count += 1;
        progress.errors += 1;
        sink.error(ScanErrorRecord {
            node_id: Some(NodeId(dir.id)),
            path: dir.path.clone(),
            phase: "enumerate".into(),
            os_code: Some(5),
            message: "Access is denied.".into(),
        })
        .map_err(ScanFailure::Sink)?;
    }
    for j in 0..spec.detached_errors {
        manifest.error_count += 1;
        progress.errors += 1;
        sink.error(ScanErrorRecord {
            node_id: None,
            path: format!("{}\\missing-{j}", spec.root_display_path),
            phase: "enumerate".into(),
            os_code: Some(2),
            message: "The system cannot find the file specified.".into(),
        })
        .map_err(ScanFailure::Sink)?;
    }
    progress.phase = ScanPhase::Finalizing;
    progress.current_path = None;
    sink.progress(progress).map_err(ScanFailure::Sink)?;
    Ok(manifest)
}

#[allow(clippy::too_many_arguments)]
fn push_dir(
    spec: &FixtureSpec,
    rng: &mut Rng,
    dirs: &mut Vec<Dir>,
    batch: &mut Vec<FileRecord>,
    manifest: &mut FixtureManifest,
    progress: &mut ScanProgress,
    id: i64,
    parent_id: i64,
    depth: u32,
    parent_path: &str,
    ordinal: u32,
) {
    let is_junction =
        spec.junction_every > 0 && ordinal > 0 && ordinal.is_multiple_of(spec.junction_every);
    let name = dir_name(rng, ordinal, is_junction);
    let path = format!("{parent_path}\\{name}");
    let modified_at = spec.now - age_days(rng) * DAY_MS;
    let (object_type, attributes, reparse_tag) = if is_junction {
        (ObjectType::ReparsePoint, Some(0x410), Some(JUNCTION_TAG))
    } else {
        (ObjectType::Directory, Some(0x10), None)
    };
    if is_junction {
        // Reparse points count as non-directory objects with unknown allocation.
        manifest.reparse_count += 1;
        manifest.file_count += 1;
        manifest.allocated_unknown_count += 1;
        progress.files_seen += 1;
    } else {
        manifest.folder_count += 1;
        progress.folders_seen += 1;
    }
    manifest.max_depth = manifest.max_depth.max(depth);
    batch.push(FileRecord {
        node_id: NodeId(id),
        parent_id: Some(NodeId(parent_id)),
        depth,
        name,
        display_path: path.clone(),
        object_type,
        logical_size: 0,
        allocated_size: None,
        created_at: Some(modified_at - 30 * DAY_MS),
        modified_at: Some(modified_at),
        attributes,
        reparse_tag,
        owner_sid: pick_owner(rng, &spec.owners),
        file_identity: None,
        hard_link_count: None,
    });
    dirs.push(Dir {
        id,
        depth,
        path,
        is_junction,
    });
}

fn weighted_index(rng: &mut Rng) -> usize {
    let total: u32 = EXTENSIONS.iter().map(|e| e.1).sum();
    let mut pick = rng.below(u64::from(total)) as u32;
    for (i, e) in EXTENSIONS.iter().enumerate() {
        if pick < e.1 {
            return i;
        }
        pick -= e.1;
    }
    0
}

/// Roughly log-uniform sizes between 2^(exp-6) and 2^(exp+2).
fn log_uniform(rng: &mut Rng, exp: u32) -> u64 {
    let lo = exp.saturating_sub(6);
    let hi = exp + 2;
    let e = lo + rng.below(u64::from(hi - lo + 1)) as u32;
    let base = 1u64 << e.min(40);
    base + rng.below(base.max(1))
}

/// Ages skewed towards recent, but with a real tail past two years.
fn age_days(rng: &mut Rng) -> i64 {
    match rng.below(100) {
        0..=34 => rng.below(30) as i64,
        35..=54 => 30 + rng.below(60) as i64,
        55..=74 => 90 + rng.below(275) as i64,
        75..=87 => 365 + rng.below(365) as i64,
        _ => 730 + rng.below(1_500) as i64,
    }
}

fn pick_owner(rng: &mut Rng, owners: &[String]) -> Option<String> {
    if owners.is_empty() {
        return None;
    }
    // Skewed: first owners get most files, like a real share.
    let idx = if rng.chance(500) {
        0
    } else {
        rng.below(owners.len() as u64) as usize
    };
    owners.get(idx).cloned()
}

fn dir_name(rng: &mut Rng, ordinal: u32, is_junction: bool) -> String {
    if is_junction {
        return format!("link-{ordinal:05}");
    }
    match rng.below(20) {
        0 => format!("Projekt Ünïcode {ordinal:05}"),
        1 => format!("文件夹-{ordinal:05}"),
        2 => format!("with spaces {ordinal:05}"),
        3 => format!("Archive.{ordinal:05}"),
        _ => format!("dir-{ordinal:05}"),
    }
}

fn file_name(rng: &mut Rng, ordinal: u64, ext: &str) -> String {
    let stem = match rng.below(25) {
        0 => format!("Bericht Größe {ordinal:07}"),
        1 => format!("報告書-{ordinal:07}"),
        2 => format!("quarterly report {ordinal:07}"),
        3 => ".hidden-config".to_string(),
        _ => format!("file-{ordinal:07}"),
    };
    if ext.is_empty() {
        stem
    } else {
        format!("{stem}.{ext}")
    }
}

/// `Scanner` adapter so fixtures can drive the same pipeline as real scans.
#[derive(Debug, Clone)]
pub struct FixtureScanner {
    spec: FixtureSpec,
}

impl FixtureScanner {
    pub fn new(spec: FixtureSpec) -> Self {
        Self { spec }
    }

    pub fn spec(&self) -> &FixtureSpec {
        &self.spec
    }
}

impl Scanner for FixtureScanner {
    fn scan(
        &self,
        _target: &ScanTarget,
        options: &ScanOptions,
        sink: &mut dyn ScanSink,
        control: &ScanControl,
    ) -> Result<ScanOutcome, ScanFailure> {
        let manifest = generate(&self.spec, sink, options.batch_size, control)?;
        Ok(ScanOutcome {
            files_seen: manifest.file_count,
            folders_seen: manifest.folder_count,
            logical_bytes: manifest.logical_bytes,
            allocated_bytes: manifest.allocated_bytes_known,
            errors: manifest.error_count,
        })
    }
}

/// In-memory sink used by tests to compute expectations independently of SQL.
#[derive(Debug, Default)]
pub struct CollectingSink {
    pub records: Vec<FileRecord>,
    pub errors: Vec<ScanErrorRecord>,
    pub batches: usize,
}

impl ScanSink for CollectingSink {
    fn records(&mut self, batch: Vec<FileRecord>) -> Result<(), AppError> {
        self.batches += 1;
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn deterministic_and_consistent_with_manifest() {
        let spec = FixtureSpec::tiny(7);
        let mut a = CollectingSink::default();
        let manifest_a = generate(&spec, &mut a, 64, &ScanControl::new()).unwrap();
        let mut b = CollectingSink::default();
        let manifest_b = generate(&spec, &mut b, 1_000, &ScanControl::new()).unwrap();
        assert_eq!(
            a.records, b.records,
            "same seed → same rows regardless of batch size"
        );
        assert_eq!(manifest_a, manifest_b);
        assert!(a.batches > b.batches);

        assert_eq!(a.records.len() as u64, spec.total_rows());
        let files = a
            .records
            .iter()
            .filter(|r| r.object_type != ObjectType::Directory)
            .count() as u64;
        let dirs = a
            .records
            .iter()
            .filter(|r| r.object_type == ObjectType::Directory)
            .count() as u64;
        assert_eq!(files, manifest_a.file_count);
        assert_eq!(dirs, manifest_a.folder_count);
        assert!(manifest_a.reparse_count > 0);
        assert_eq!(
            a.records.iter().map(|r| r.logical_size).sum::<u64>(),
            manifest_a.logical_bytes
        );
        assert_eq!(a.errors.len() as u64, manifest_a.error_count);

        // Structural sanity: parents precede children, depth is parent+1, ids unique.
        let mut depth_by_id: HashMap<i64, u32> = HashMap::new();
        for r in &a.records {
            assert!(depth_by_id.insert(r.node_id.0, r.depth).is_none());
            match r.parent_id {
                None => assert_eq!(r.depth, 0),
                Some(p) => assert_eq!(depth_by_id[&p.0] + 1, r.depth),
            }
            assert!(r.depth <= spec.max_depth + 1);
        }
        assert!(a
            .records
            .iter()
            .filter(|r| r.object_type == ObjectType::File)
            .any(|r| r.logical_size == 0));
    }

    #[test]
    fn different_seeds_differ_and_cancellation_stops() {
        let mut a = CollectingSink::default();
        generate(&FixtureSpec::tiny(1), &mut a, 100, &ScanControl::new()).unwrap();
        let mut b = CollectingSink::default();
        generate(&FixtureSpec::tiny(2), &mut b, 100, &ScanControl::new()).unwrap();
        assert_ne!(a.records, b.records);

        let control = ScanControl::new();
        control.cancel();
        let mut c = CollectingSink::default();
        assert_eq!(
            generate(&FixtureSpec::tiny(1), &mut c, 100, &control),
            Err(ScanFailure::Cancelled)
        );
    }
}
