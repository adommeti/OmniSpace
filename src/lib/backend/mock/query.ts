import type {
  AgeBreakdown,
  AgeBreakdownRequest,
  AgeBucket,
  AppError,
  Breakdown,
  DirectoryStats,
  ExtensionStat,
  FileRecord,
  NodeEntry,
  NodeFilter,
  ObjectType,
  OwnerBreakdownRequest,
  OwnerStat,
  Page,
  PageRequest,
  ScanErrorEntry,
  ScanSummary,
  ScopeSummary,
  SearchRequest,
  SearchResult,
  SortSpec,
} from "@/lib/tauri";
import {
  AppErrorException,
  DEFAULT_AGE_THRESHOLDS_DAYS,
  MAX_BREAKDOWN_LIMIT,
  MAX_PAGE_SIZE,
  isActiveScan,
} from "@/lib/tauri";
import { SCAN_PROFILE_DESCRIPTORS } from "@/lib/scan-profiles";

import { hashString } from "./engine";

/**
 * In-process stand-in for the Rust query service (`src-tauri/src/query`).
 *
 * One bounded synthetic tree per scan (a few thousand to ~30k nodes, seeded
 * from the scan path so it is stable across reloads) answers the same
 * request shapes with the same server-side semantics: paging is clamped to
 * `MAX_PAGE_SIZE`, breakdowns to `MAX_BREAKDOWN_LIMIT`, sorting/filtering
 * happen here — never in components. Byte totals are scaled so the root of
 * the tree matches the scan summary; the root scope reports the scan's own
 * counters so the workspace agrees with the scan header.
 */

const DAY_MS = 86_400_000;
const CLUSTER = 4096;
const MAX_TREE_NODES = 30_000;
const MAX_ERROR_ROWS = 5_000;

interface MockNode {
  record: FileRecord;
  extension: string | null;
  errorCount: number;
  /** Direct children ids (directories only). */
  children: number[];
}

interface MockTree {
  nodes: MockNode[];
  stats: Map<number, DirectoryStats>;
  errors: ScanErrorEntry[];
  ownerNames: Map<string, string | null>;
}

/** Deterministic xorshift-style generator so trees are stable per path. */
class Rng {
  private state: number;
  constructor(seed: number) {
    this.state = seed >>> 0 || 0x9e3779b9;
  }
  next(): number {
    let x = this.state;
    x ^= x << 13;
    x >>>= 0;
    x ^= x >>> 17;
    x ^= x << 5;
    x >>>= 0;
    this.state = x;
    return x / 0x100000000;
  }
  below(n: number): number {
    return Math.floor(this.next() * n);
  }
  chance(p: number): boolean {
    return this.next() < p;
  }
}

const FOLDER_WORDS = [
  "Projects",
  "archive",
  "Users",
  "Public",
  "renders",
  "cad",
  "legacy",
  "backups",
  "src",
  "logs",
  "media",
  "exports",
  "2019",
  "2023",
  "quarterly",
  "temp",
  "vendor",
  "node_modules",
  "Documents",
  "Downloads",
  "Pictures",
  "builds",
  "seq_0412",
  "raw",
  "Ünïcode ✓ folder",
  "very long directory name used to exercise truncation in the tree pane",
];

/** [extension | null, weight, size exponent (log10 of typical bytes)] */
const EXTENSIONS: readonly [string | null, number, number][] = [
  ["dll", 6, 5.4],
  ["exe", 3, 6.1],
  ["log", 8, 4.5],
  ["txt", 8, 3.2],
  ["json", 5, 3.4],
  ["xml", 3, 3.8],
  ["jpg", 7, 6.2],
  ["png", 6, 5.3],
  ["mp4", 2, 8.6],
  ["mov", 1, 9.0],
  ["iso", 1, 9.4],
  ["zip", 3, 7.5],
  ["7z", 1, 7.9],
  ["pst", 1, 9.2],
  ["docx", 5, 5.0],
  ["xlsx", 4, 5.2],
  ["pdf", 5, 5.9],
  ["psd", 2, 8.1],
  ["dwg", 2, 6.9],
  ["step", 1, 7.2],
  ["bak", 2, 8.4],
  ["vhdx", 1, 10.2],
  ["dat", 3, 6.5],
  ["tmp", 4, 4.0],
  ["cs", 4, 3.6],
  ["ts", 4, 3.5],
  ["rs", 2, 3.7],
  ["h", 2, 3.3],
  ["exr", 2, 7.4],
  [null, 5, 4.2],
];
const EXT_TOTAL = EXTENSIONS.reduce((a, [, w]) => a + w, 0);

function pickExtension(rng: Rng): [string | null, number] {
  let r = rng.next() * EXT_TOTAL;
  for (const [ext, w, exp] of EXTENSIONS) {
    r -= w;
    if (r <= 0) return [ext, exp];
  }
  return [null, 4];
}

const FILE_STEMS = [
  "report",
  "render",
  "backup",
  "invoice",
  "capture",
  "dataset",
  "build",
  "snapshot",
  "photo",
  "video",
  "notes",
  "config",
  "cache",
  "export",
  "IMG",
  "DSC",
  "Ünïcode ✓ file",
  "Very long file name that keeps going and going to test how the grid truncates it",
];

/** Age distribution in days: heavy recent tail, long stale tail. */
function ageDays(rng: Rng): number {
  const r = rng.next();
  if (r < 0.25) return rng.below(30);
  if (r < 0.45) return 30 + rng.below(60);
  if (r < 0.7) return 90 + rng.below(275);
  if (r < 0.88) return 365 + rng.below(365);
  return 730 + rng.below(2_500);
}

function logUniform(rng: Rng, exp: number): number {
  const e = exp + (rng.next() * 2 - 1) * 1.2;
  return Math.max(0, Math.round(10 ** e));
}

/** Simulates a scan's optional metadata from its profile and target. */
function capabilities(summary: ScanSummary) {
  const flags = SCAN_PROFILE_DESCRIPTORS[summary.profile].flags;
  const network = summary.targetKind === "uncPath" || summary.targetKind === "mappedDrive";
  return {
    ownersCollected: flags.collectOwner,
    allocatedAvailable: flags.collectAllocatedSize && !network && summary.allocatedBytes !== null,
    identity: flags.collectFileIdentity,
  };
}

function ownerPool(count: number): { sids: string[]; names: Map<string, string | null> } {
  const sids: string[] = [];
  const names = new Map<string, string | null>();
  for (let i = 0; i < count; i++) {
    const rid = 1000 + i;
    const sid = `S-1-5-21-2004336-1817-3423-${rid}`;
    sids.push(sid);
    // A handful of SIDs are unresolved (deleted accounts): the SID stays visible.
    names.set(sid, i % 7 === 5 ? null : `CORP\\user${rid}`);
  }
  sids.push("S-1-5-18");
  names.set("S-1-5-18", "NT AUTHORITY\\SYSTEM");
  sids.push("S-1-5-32-544");
  names.set("S-1-5-32-544", "BUILTIN\\Administrators");
  return { sids, names };
}

/** Node budget per scan (bounded regardless of the summary's counters). */
function nodeBudget(summary: ScanSummary): number {
  const objects = summary.fileCount + summary.folderCount;
  if (objects === 0) return 0;
  const byKind =
    summary.targetKind === "uncPath"
      ? 24_000
      : summary.targetKind === "localVolume"
        ? 18_000
        : summary.targetKind === "mappedDrive"
          ? 12_000
          : 6_000;
  return Math.min(MAX_TREE_NODES, Math.max(400, Math.min(byKind, objects)));
}

export function buildMockTree(summary: ScanSummary, nowMs: number): MockTree {
  const rng = new Rng(hashString(`${summary.displayPath}|${summary.scanId}`));
  const caps = capabilities(summary);
  const owners = caps.ownersCollected
    ? ownerPool(24)
    : { sids: [] as string[], names: new Map<string, string | null>() };
  const budget = nodeBudget(summary);
  const dirBudget = Math.max(1, Math.round(budget * 0.075));
  const fileBudget = Math.max(0, budget - dirBudget - 1);
  const maxDepth = 9;
  const root = summary.displayPath;

  const nodes: MockNode[] = [];
  const push = (record: FileRecord, extension: string | null): MockNode => {
    const node: MockNode = { record, extension, errorCount: 0, children: [] };
    nodes.push(node);
    return node;
  };

  push(
    {
      nodeId: 1,
      parentId: null,
      depth: 0,
      name: root,
      displayPath: root,
      objectType: "directory",
      logicalSize: 0,
      allocatedSize: null,
      createdAt: nowMs - 1_200 * DAY_MS,
      modifiedAt: nowMs - DAY_MS,
      attributes: 0x10,
      reparseTag: null,
      ownerSid: owners.sids[0] ?? null,
      fileIdentity: null,
      hardLinkCount: null,
    },
    null,
  );

  // ---- directories (parents always precede children) ----------------------
  const dirIds: number[] = [1];
  const usedNames = new Map<number, Set<string>>();
  const uniqueName = (parentId: number, base: string): string => {
    let set = usedNames.get(parentId);
    if (!set) usedNames.set(parentId, (set = new Set()));
    let name = base;
    let n = 2;
    while (set.has(name.toLowerCase())) name = `${base} (${n++})`;
    set.add(name.toLowerCase());
    return name;
  };
  for (let i = 0; i < dirBudget; i++) {
    let parentId: number;
    if (dirIds.length > 8 && rng.chance(0.6)) {
      parentId = dirIds[dirIds.length - 1 - rng.below(8)] ?? 1;
    } else {
      parentId = dirIds[rng.below(dirIds.length)] ?? 1;
    }
    let parent = nodes[parentId - 1];
    if (!parent || parent.record.depth + 1 > maxDepth || parent.record.objectType !== "directory") {
      parent = nodes[0]!;
      parentId = 1;
    }
    const id = nodes.length + 1;
    const isJunction = i > 0 && i % 400 === 0;
    const name = uniqueName(
      parentId,
      FOLDER_WORDS[rng.below(FOLDER_WORDS.length)] ?? `folder-${i}`,
    );
    const parentPath = parent.record.displayPath;
    const displayPath = `${parentPath}${parentPath.endsWith("\\") ? "" : "\\"}${name}`;
    const modified = nowMs - ageDays(rng) * DAY_MS;
    push(
      {
        nodeId: id,
        parentId,
        depth: parent.record.depth + 1,
        name,
        displayPath,
        objectType: isJunction ? "reparsePoint" : "directory",
        logicalSize: 0,
        allocatedSize: null,
        createdAt: modified - rng.below(300) * DAY_MS,
        modifiedAt: modified,
        attributes: isJunction ? 0x410 : 0x10,
        reparseTag: isJunction ? 0xa0000003 : null,
        ownerSid: owners.sids.length ? owners.sids[rng.below(owners.sids.length)]! : null,
        fileIdentity: null,
        hardLinkCount: null,
      },
      null,
    );
    parent.children.push(id);
    if (!isJunction) dirIds.push(id);
  }

  // ---- files ---------------------------------------------------------------
  // Skew file placement so a few directories are very large (paging matters).
  const hotDirs = dirIds.slice(0, Math.max(1, Math.min(6, dirIds.length)));
  let identityCounter = 1;
  for (let i = 0; i < fileBudget; i++) {
    const parentId = rng.chance(0.3)
      ? (hotDirs[rng.below(hotDirs.length)] ?? 1)
      : (dirIds[rng.below(dirIds.length)] ?? 1);
    const parent = nodes[parentId - 1]!;
    const [ext, exp] = pickExtension(rng);
    const stem = FILE_STEMS[rng.below(FILE_STEMS.length)] ?? "file";
    const base = ext ? `${stem}_${i.toString(36)}.${ext}` : `${stem}_${i.toString(36)}`;
    const name = uniqueName(parentId, base);
    const logical = rng.chance(0.02) ? 0 : logUniform(rng, exp);
    const allocated =
      !caps.allocatedAvailable || rng.chance(0.015) ? null : Math.ceil(logical / CLUSTER) * CLUSTER;
    const modifiedAt = nowMs - ageDays(rng) * DAY_MS - rng.below(DAY_MS);
    const createdAt = modifiedAt - rng.below(400) * DAY_MS;
    // ~1% of files are a second hard link to the previous file: same identity,
    // link count 2 on both entries, own size (entries are never deduplicated).
    const previous = nodes[nodes.length - 1];
    const linked =
      caps.identity &&
      rng.chance(0.01) &&
      previous?.record.objectType === "file" &&
      !!previous.record.fileIdentity;
    let identity: number[] | null = null;
    if (linked && previous?.record.fileIdentity) {
      identity = previous.record.fileIdentity.slice();
      previous.record.hardLinkCount = 2;
    } else if (caps.identity) {
      identityCounter += 1;
      identity = Array.from({ length: 16 }, (_, k) => (identityCounter >> (k * 4)) & 0xff);
    }
    const id = nodes.length + 1;
    const parentPath = parent.record.displayPath;
    push(
      {
        nodeId: id,
        parentId,
        depth: parent.record.depth + 1,
        name,
        displayPath: `${parentPath}${parentPath.endsWith("\\") ? "" : "\\"}${name}`,
        objectType: "file",
        logicalSize: logical,
        allocatedSize: allocated,
        createdAt,
        modifiedAt: rng.chance(0.003) ? null : modifiedAt,
        attributes: rng.chance(0.05) ? 0x22 : 0x20,
        reparseTag: null,
        ownerSid: owners.sids.length ? owners.sids[rng.below(owners.sids.length)]! : null,
        fileIdentity: identity,
        hardLinkCount: caps.identity ? (linked ? 2 : 1) : null,
      },
      ext,
    );
    parent.children.push(id);
  }

  // ---- scale bytes so the tree matches the scan's logical total ------------
  const rawTotal = nodes.reduce(
    (a, n) => a + (n.record.objectType === "file" ? n.record.logicalSize : 0),
    0,
  );
  if (rawTotal > 0 && summary.logicalBytes > 0) {
    const factor = summary.logicalBytes / rawTotal;
    for (const n of nodes) {
      if (n.record.objectType !== "file") continue;
      n.record.logicalSize = Math.round(n.record.logicalSize * factor);
      if (n.record.allocatedSize !== null) {
        n.record.allocatedSize = Math.ceil(n.record.logicalSize / CLUSTER) * CLUSTER;
      }
    }
  }

  // ---- errors --------------------------------------------------------------
  const errors: ScanErrorEntry[] = [];
  const errorTotal = Math.min(summary.errorCount, MAX_ERROR_ROWS);
  const denied: [number, string][] = [
    [5, "Access is denied."],
    [32, "The process cannot access the file because it is being used by another process."],
    [3, "The system cannot find the path specified."],
    [1920, "The file cannot be accessed by the system."],
    [206, "The filename or extension is too long."],
  ];
  for (let i = 0; i < errorTotal; i++) {
    const [osCode, message] = denied[i % denied.length]!;
    const detached = osCode === 3 && rng.chance(0.5);
    const target = detached ? null : nodes[dirIds[rng.below(dirIds.length)]! - 1]!;
    if (target) target.errorCount += 1;
    errors.push({
      errorId: i + 1,
      nodeId: target ? target.record.nodeId : null,
      path: target
        ? target.record.displayPath
        : `${root}${root.endsWith("\\") ? "" : "\\"}lost+found\\ghost-${i}`,
      phase: osCode === 5 ? "enumerate" : osCode === 1920 ? "metadata" : "enumerate",
      osCode,
      message,
    });
  }
  if (summary.failure && errors.length === 0) {
    errors.push({
      errorId: 1,
      nodeId: null,
      path: summary.failure.path ?? root,
      phase: "open",
      osCode: summary.failure.osCode ?? null,
      message: summary.failure.message,
    });
  }

  // ---- directory rollups (children processed before parents) ---------------
  const stats = new Map<number, DirectoryStats>();
  for (let idx = nodes.length - 1; idx >= 0; idx--) {
    const n = nodes[idx]!;
    if (n.record.objectType !== "directory" && n.record.objectType !== "reparsePoint") continue;
    const s: DirectoryStats = {
      nodeId: n.record.nodeId,
      fileCount: 0,
      folderCount: 0,
      logicalBytes: 0,
      allocatedBytesKnown: 0,
      allocatedUnknownCount: 0,
      errorCount: n.errorCount,
      newestModifiedAt: null,
    };
    for (const childId of n.children) {
      const c = nodes[childId - 1]!;
      if (c.record.objectType === "file") {
        s.fileCount += 1;
        s.logicalBytes += c.record.logicalSize;
        if (c.record.allocatedSize === null) s.allocatedUnknownCount += 1;
        else s.allocatedBytesKnown += c.record.allocatedSize;
        if (c.record.modifiedAt !== null) {
          s.newestModifiedAt = Math.max(s.newestModifiedAt ?? 0, c.record.modifiedAt);
        }
      } else {
        const cs = stats.get(childId);
        s.folderCount += 1 + (cs?.folderCount ?? 0);
        s.fileCount += cs?.fileCount ?? 0;
        s.logicalBytes += cs?.logicalBytes ?? 0;
        s.allocatedBytesKnown += cs?.allocatedBytesKnown ?? 0;
        s.allocatedUnknownCount += cs?.allocatedUnknownCount ?? 0;
        s.errorCount += cs?.errorCount ?? 0;
        if (cs?.newestModifiedAt != null) {
          s.newestModifiedAt = Math.max(s.newestModifiedAt ?? 0, cs.newestModifiedAt);
        }
      }
    }
    stats.set(n.record.nodeId, s);
  }

  return { nodes, stats, errors, ownerNames: owners.names };
}

// ---------------------------------------------------------------------------
// Query semantics
// ---------------------------------------------------------------------------

function notFound(code: string, message: string): AppErrorException {
  const error: AppError = { code, category: "validation", message, retryable: false };
  return new AppErrorException(error);
}

function clampPage(page: PageRequest): PageRequest {
  const limit = Math.min(MAX_PAGE_SIZE, Math.max(1, Math.floor(page.limit) || 1));
  const offset = Math.max(0, Math.floor(page.offset) || 0);
  return { offset, limit };
}

function clampLimit(limit: number): number {
  return Math.min(MAX_BREAKDOWN_LIMIT, Math.max(1, Math.floor(limit) || 1));
}

function isFile(node: MockNode): boolean {
  return node.record.objectType !== "directory";
}

/** Sort key value with the same nulls-last/rollup semantics as `order_clause`. */
function sortValue(
  node: MockNode,
  stats: DirectoryStats | undefined,
  key: SortSpec["key"],
): number | string | null {
  switch (key) {
    case "name":
      return node.record.name.toLowerCase();
    case "logicalSize":
      return stats ? stats.logicalBytes : node.record.logicalSize;
    case "allocatedSize":
      return stats ? stats.allocatedBytesKnown : node.record.allocatedSize;
    case "modifiedAt":
      return node.record.modifiedAt;
    case "createdAt":
      return node.record.createdAt;
    case "extension":
      return node.extension;
    case "path":
      return node.record.displayPath.toLowerCase();
  }
}

function compareNodes(tree: MockTree, sort: SortSpec) {
  const dir = sort.direction === "asc" ? 1 : -1;
  return (a: MockNode, b: MockNode): number => {
    const sa = a.record.objectType === "directory" ? tree.stats.get(a.record.nodeId) : undefined;
    const sb = b.record.objectType === "directory" ? tree.stats.get(b.record.nodeId) : undefined;
    const va = sortValue(a, sa, sort.key);
    const vb = sortValue(b, sb, sort.key);
    // Nulls sort last regardless of direction (allocated/extension/timestamp semantics).
    if (va === null && vb !== null) return 1;
    if (vb === null && va !== null) return -1;
    let cmp = 0;
    if (va !== null && vb !== null) {
      cmp = va < vb ? -1 : va > vb ? 1 : 0;
    }
    if (cmp !== 0) return cmp * dir;
    const byName = a.record.name.toLowerCase().localeCompare(b.record.name.toLowerCase());
    if (byName !== 0) return byName;
    return a.record.nodeId - b.record.nodeId;
  };
}

function toEntry(tree: MockTree, node: MockNode, aggregatesReady: boolean): NodeEntry {
  const stats =
    aggregatesReady && node.record.objectType === "directory"
      ? tree.stats.get(node.record.nodeId)
      : undefined;
  const entry: NodeEntry = {
    node: { ...node.record, fileIdentity: node.record.fileIdentity?.slice() ?? null },
    extension: node.extension,
    errorCount: stats ? stats.errorCount : node.errorCount,
  };
  if (stats) entry.stats = { ...stats };
  return entry;
}

function subtreeIds(tree: MockTree, scopeId: number): Set<number> {
  const out = new Set<number>();
  const stack = [scopeId];
  while (stack.length) {
    const id = stack.pop()!;
    if (out.has(id)) continue;
    out.add(id);
    const node = tree.nodes[id - 1];
    if (node) for (const c of node.children) stack.push(c);
  }
  return out;
}

function matchesFilter(node: MockNode, filter: NodeFilter, scope: Set<number> | null): boolean {
  const r = node.record;
  if (scope && (r.parentId === null || !scope.has(r.parentId))) return false;
  const lower = (s: string) => s.toLowerCase();
  if (filter.pathContains && !lower(r.displayPath).includes(lower(filter.pathContains)))
    return false;
  if (filter.pathStartsWith && !lower(r.displayPath).startsWith(lower(filter.pathStartsWith)))
    return false;
  if (filter.nameContains && !lower(r.name).includes(lower(filter.nameContains))) return false;
  if (filter.extensions && filter.extensions.length > 0) {
    const ext = node.extension ?? "";
    if (!filter.extensions.some((e) => e.toLowerCase() === ext)) return false;
  }
  if (filter.objectTypes && filter.objectTypes.length > 0) {
    if (!filter.objectTypes.includes(r.objectType)) return false;
  }
  if (filter.minLogicalSize != null && r.logicalSize < filter.minLogicalSize) return false;
  if (filter.maxLogicalSize != null && r.logicalSize > filter.maxLogicalSize) return false;
  if (filter.minAllocatedSize != null) {
    if (r.allocatedSize === null || r.allocatedSize < filter.minAllocatedSize) return false;
  }
  if (filter.maxAllocatedSize != null) {
    if (r.allocatedSize === null || r.allocatedSize > filter.maxAllocatedSize) return false;
  }
  if (
    filter.modifiedAfter != null &&
    (r.modifiedAt === null || r.modifiedAt < filter.modifiedAfter)
  )
    return false;
  if (
    filter.modifiedBefore != null &&
    (r.modifiedAt === null || r.modifiedAt >= filter.modifiedBefore)
  )
    return false;
  if (filter.createdAfter != null && (r.createdAt === null || r.createdAt < filter.createdAfter))
    return false;
  if (filter.createdBefore != null && (r.createdAt === null || r.createdAt >= filter.createdBefore))
    return false;
  if (filter.ownerSids && filter.ownerSids.length > 0) {
    if (r.ownerSid === null || !filter.ownerSids.includes(r.ownerSid)) return false;
  }
  if (filter.hasErrors === true && node.errorCount === 0) return false;
  if (filter.hasErrors === false && node.errorCount > 0) return false;
  return true;
}

export interface QuerySource {
  getScan(scanId: string): ScanSummary | undefined;
}

export class MockQueryEngine {
  private readonly trees = new Map<string, { builtFor: string; tree: MockTree }>();

  constructor(
    private readonly scans: QuerySource,
    private readonly now: () => Date,
  ) {}

  /** Test/dev seam: force a rebuild for a scan (e.g. after it completed). */
  invalidate(scanId: string): void {
    this.trees.delete(scanId);
  }

  private open(scanId: string): { summary: ScanSummary; tree: MockTree; ready: boolean } {
    const summary = this.scans.getScan(scanId);
    if (!summary) throw notFound("SCAN_NOT_FOUND", "That scan does not exist.");
    if (summary.state === "queued") {
      throw notFound("SCAN_NOT_STARTED", "The scan database has not been created yet.");
    }
    if (summary.state === "failed" && summary.fileCount === 0) {
      throw notFound("SCAN_DB_UNAVAILABLE", "This scan failed before any results were stored.");
    }
    // Rebuild when the scan's counters changed (a completed scan differs from its running snapshot).
    const stamp = `${summary.state}|${summary.fileCount}|${summary.folderCount}|${summary.logicalBytes}|${summary.errorCount}`;
    let cached = this.trees.get(scanId);
    if (!cached || cached.builtFor !== stamp) {
      cached = { builtFor: stamp, tree: buildMockTree(summary, this.now().getTime()) };
      this.trees.set(scanId, cached);
    }
    return { summary, tree: cached.tree, ready: !isActiveScan(summary) };
  }

  scopeSummary(scanId: string, nodeId: number | null | undefined): ScopeSummary {
    const { summary, tree, ready } = this.open(scanId);
    const partial = !ready;
    const base: ScopeSummary = {
      scanId,
      nodeId: nodeId ?? null,
      fileCount: 0,
      folderCount: 0,
      logicalBytes: 0,
      allocatedBytesKnown: 0,
      allocatedUnknownCount: 0,
      errorCount: 0,
      newestModifiedAt: null,
      hardLinks: {
        linkEntries: 0,
        unresolvedEntries: 0,
        extraEntries: 0,
        extraLogicalBytes: 0,
        extraAllocatedBytes: 0,
      },
      partial,
    };
    if (nodeId == null || nodeId === 1) {
      const rootStats = tree.stats.get(1);
      const allocatedUnknown = rootStats?.allocatedUnknownCount ?? 0;
      return {
        ...base,
        fileCount: summary.fileCount,
        folderCount: summary.folderCount,
        logicalBytes: summary.logicalBytes,
        allocatedBytesKnown: summary.allocatedBytes ?? 0,
        allocatedUnknownCount:
          summary.allocatedBytes === null ? Math.max(1, summary.fileCount) : allocatedUnknown,
        errorCount: summary.errorCount,
        newestModifiedAt: rootStats?.newestModifiedAt ?? null,
        hardLinks: ready ? this.hardLinks(tree, null) : base.hardLinks,
      };
    }
    const node = tree.nodes[nodeId - 1];
    if (!node) throw notFound("NODE_NOT_FOUND", `Node ${nodeId} does not exist in this scan.`);
    if (!ready) return base;
    const stats = tree.stats.get(nodeId);
    if (node.record.objectType === "directory" && stats) {
      return {
        ...base,
        fileCount: stats.fileCount,
        folderCount: stats.folderCount,
        logicalBytes: stats.logicalBytes,
        allocatedBytesKnown: stats.allocatedBytesKnown,
        allocatedUnknownCount: stats.allocatedUnknownCount,
        errorCount: stats.errorCount,
        newestModifiedAt: stats.newestModifiedAt,
        hardLinks: this.hardLinks(tree, nodeId),
      };
    }
    return {
      ...base,
      fileCount: node.record.objectType === "file" ? 1 : 0,
      logicalBytes: node.record.logicalSize,
      allocatedBytesKnown: node.record.allocatedSize ?? 0,
      allocatedUnknownCount: node.record.allocatedSize === null ? 1 : 0,
      errorCount: node.errorCount,
      newestModifiedAt: node.record.modifiedAt,
    };
  }

  private hardLinks(tree: MockTree, scope: number | null): ScopeSummary["hardLinks"] {
    const ids = scope === null ? null : subtreeIds(tree, scope);
    const seen = new Map<string, number>();
    const out = {
      linkEntries: 0,
      unresolvedEntries: 0,
      extraEntries: 0,
      extraLogicalBytes: 0,
      extraAllocatedBytes: 0,
    };
    for (const n of tree.nodes) {
      const r = n.record;
      if (r.objectType !== "file" || (r.hardLinkCount ?? 1) <= 1) continue;
      if (ids && (r.parentId === null || !ids.has(r.parentId))) continue;
      out.linkEntries += 1;
      if (!r.fileIdentity) {
        out.unresolvedEntries += 1;
        continue;
      }
      const key = r.fileIdentity.join(",");
      const count = (seen.get(key) ?? 0) + 1;
      seen.set(key, count);
      if (count > 1) {
        out.extraEntries += 1;
        out.extraLogicalBytes += r.logicalSize;
        out.extraAllocatedBytes += r.allocatedSize ?? 0;
      }
    }
    return out;
  }

  listChildren(
    scanId: string,
    parentId: number | null,
    sort: SortSpec,
    page: PageRequest,
  ): Page<NodeEntry> {
    const { tree, ready } = this.open(scanId);
    const p = clampPage(page);
    let candidates: MockNode[];
    if (parentId === null) {
      candidates = [tree.nodes[0]!];
    } else {
      const parent = tree.nodes[parentId - 1];
      if (!parent) throw notFound("NODE_NOT_FOUND", `Node ${parentId} does not exist.`);
      candidates = parent.children.map((id) => tree.nodes[id - 1]!);
    }
    const sorted = candidates.slice().sort(compareNodes(tree, sort));
    return {
      items: sorted.slice(p.offset, p.offset + p.limit).map((n) => toEntry(tree, n, ready)),
      offset: p.offset,
      total: sorted.length,
      partial: !ready,
    };
  }

  largestFiles(
    scanId: string,
    scope: number | null | undefined,
    limit: number,
  ): Breakdown<NodeEntry> {
    const { tree, ready } = this.open(scanId);
    const n = clampLimit(limit);
    const ids = scope == null ? null : subtreeIds(tree, scope);
    const files = tree.nodes.filter(
      (node) =>
        isFile(node) && (!ids || (node.record.parentId !== null && ids.has(node.record.parentId))),
    );
    files.sort(
      (a, b) => b.record.logicalSize - a.record.logicalSize || a.record.nodeId - b.record.nodeId,
    );
    return { items: files.slice(0, n).map((f) => toEntry(tree, f, ready)), partial: !ready };
  }

  searchNodes(scanId: string, request: SearchRequest): SearchResult {
    const { tree, ready } = this.open(scanId);
    const p = clampPage(request.page);
    const filter = request.filter;
    if (filter.extensions && filter.extensions.length > 200) {
      throw notFound("TOO_MANY_EXTENSIONS", "At most 200 extensions may be filtered at once.");
    }
    if (filter.ownerSids && filter.ownerSids.length > 200) {
      throw notFound("TOO_MANY_OWNERS", "At most 200 owners may be filtered at once.");
    }
    const scope = filter.scope == null ? null : subtreeIds(tree, filter.scope);
    const matched = tree.nodes.filter((n) => matchesFilter(n, filter, scope));
    matched.sort(compareNodes(tree, request.sort));
    const totals = request.includeTotals
      ? matched.reduce(
          (t, n) => {
            t.matched += 1;
            if (isFile(n)) {
              t.logicalBytes += n.record.logicalSize;
              if (n.record.allocatedSize === null) t.allocatedUnknownCount += 1;
              else t.allocatedBytesKnown += n.record.allocatedSize;
            }
            return t;
          },
          { matched: 0, logicalBytes: 0, allocatedBytesKnown: 0, allocatedUnknownCount: 0 },
        )
      : undefined;
    const result: SearchResult = {
      page: {
        items: matched.slice(p.offset, p.offset + p.limit).map((n) => toEntry(tree, n, ready)),
        offset: p.offset,
        total: totals ? totals.matched : null,
        partial: !ready,
      },
    };
    if (totals) result.totals = totals;
    return result;
  }

  private filesInScope(tree: MockTree, scope: number | null | undefined): MockNode[] {
    const ids = scope == null ? null : subtreeIds(tree, scope);
    return tree.nodes.filter(
      (n) => isFile(n) && (!ids || (n.record.parentId !== null && ids.has(n.record.parentId))),
    );
  }

  extensionBreakdown(
    scanId: string,
    scope: number | null | undefined,
    limit: number,
  ): Breakdown<ExtensionStat> {
    const { tree, ready } = this.open(scanId);
    const n = clampLimit(limit);
    const groups = new Map<string | null, ExtensionStat>();
    for (const node of this.filesInScope(tree, scope)) {
      const key = node.extension;
      let g = groups.get(key);
      if (!g) {
        g = {
          extension: key,
          fileCount: 0,
          logicalBytes: 0,
          allocatedBytesKnown: 0,
          allocatedUnknownCount: 0,
        };
        groups.set(key, g);
      }
      g.fileCount += 1;
      g.logicalBytes += node.record.logicalSize;
      if (node.record.allocatedSize === null) g.allocatedUnknownCount += 1;
      else g.allocatedBytesKnown += node.record.allocatedSize;
    }
    const items = [...groups.values()].sort(
      (a, b) =>
        b.logicalBytes - a.logicalBytes ||
        b.fileCount - a.fileCount ||
        (a.extension ?? "").localeCompare(b.extension ?? ""),
    );
    return { items: items.slice(0, n), partial: !ready };
  }

  ageBreakdown(scanId: string, request: AgeBreakdownRequest): AgeBreakdown {
    const { tree, ready } = this.open(scanId);
    const thresholds = [
      ...new Set(
        (request.thresholdsDays?.length ? request.thresholdsDays : DEFAULT_AGE_THRESHOLDS_DAYS)
          .map((d) => Math.max(1, Math.floor(d)))
          .filter((d) => Number.isFinite(d)),
      ),
    ].sort((a, b) => a - b);
    const buckets: AgeBucket[] = [];
    let lower = 0;
    for (const t of thresholds) {
      buckets.push({
        minAgeDays: lower,
        maxAgeDays: t,
        fileCount: 0,
        logicalBytes: 0,
        allocatedBytesKnown: 0,
        allocatedUnknownCount: 0,
      });
      lower = t;
    }
    buckets.push({
      minAgeDays: lower,
      maxAgeDays: null,
      fileCount: 0,
      logicalBytes: 0,
      allocatedBytesKnown: 0,
      allocatedUnknownCount: 0,
    });
    let unknownFileCount = 0;
    let unknownLogicalBytes = 0;
    for (const node of this.filesInScope(tree, request.scope)) {
      const m = node.record.modifiedAt;
      if (m === null) {
        unknownFileCount += 1;
        unknownLogicalBytes += node.record.logicalSize;
        continue;
      }
      const age = Math.max(0, (request.now - m) / DAY_MS);
      const bucket =
        buckets.find((b) => age >= b.minAgeDays && (b.maxAgeDays === null || age < b.maxAgeDays)) ??
        buckets[buckets.length - 1]!;
      bucket.fileCount += 1;
      bucket.logicalBytes += node.record.logicalSize;
      if (node.record.allocatedSize === null) bucket.allocatedUnknownCount += 1;
      else bucket.allocatedBytesKnown += node.record.allocatedSize;
    }
    return { buckets, unknownFileCount, unknownLogicalBytes, partial: !ready };
  }

  ownerBreakdown(scanId: string, request: OwnerBreakdownRequest): Breakdown<OwnerStat> {
    const { tree, ready } = this.open(scanId);
    const n = clampLimit(request.limit);
    const staleBefore = request.now - Math.max(0, request.staleAfterDays) * DAY_MS;
    const groups = new Map<string | null, OwnerStat>();
    for (const node of this.filesInScope(tree, request.scope)) {
      const sid = node.record.ownerSid;
      let g = groups.get(sid);
      if (!g) {
        g = {
          ownerSid: sid,
          ownerName: sid === null ? null : (tree.ownerNames.get(sid) ?? null),
          fileCount: 0,
          logicalBytes: 0,
          allocatedBytesKnown: 0,
          allocatedUnknownCount: 0,
          staleLogicalBytes: 0,
          staleFileCount: 0,
        };
        groups.set(sid, g);
      }
      g.fileCount += 1;
      g.logicalBytes += node.record.logicalSize;
      if (node.record.allocatedSize === null) g.allocatedUnknownCount += 1;
      else g.allocatedBytesKnown += node.record.allocatedSize;
      if (node.record.modifiedAt !== null && node.record.modifiedAt < staleBefore) {
        g.staleFileCount += 1;
        g.staleLogicalBytes += node.record.logicalSize;
      }
    }
    const items = [...groups.values()].sort(
      (a, b) => b.logicalBytes - a.logicalBytes || b.fileCount - a.fileCount,
    );
    return { items: items.slice(0, n), partial: !ready };
  }

  nodeAncestry(scanId: string, nodeId: number): NodeEntry[] {
    const { tree, ready } = this.open(scanId);
    const chain: NodeEntry[] = [];
    let cursor: number | null = nodeId;
    while (cursor !== null && chain.length < 512) {
      const node: MockNode | undefined = tree.nodes[cursor - 1];
      if (!node) {
        if (chain.length === 0)
          throw notFound("NODE_NOT_FOUND", `Node ${nodeId} does not exist in this scan.`);
        break;
      }
      chain.push(toEntry(tree, node, ready));
      cursor = node.record.parentId;
    }
    return chain.reverse();
  }

  /**
   * Files a duplicate run would consider (PRD FR-803 stage A). Metadata only:
   * the mock has no file contents, so the duplicate engine simulates the
   * hashing stages on top of this list.
   */
  duplicateCandidates(
    scanId: string,
    scope: number | null | undefined,
    minSizeBytes: number,
  ): {
    nodeId: number;
    displayPath: string;
    size: number;
    modifiedAt: number | null;
    ownerSid: string | null;
  }[] {
    const { tree } = this.open(scanId);
    return this.filesInScope(tree, scope)
      .filter((n) => n.record.logicalSize >= Math.max(1, minSizeBytes))
      .map((n) => ({
        nodeId: n.record.nodeId,
        displayPath: n.record.displayPath,
        size: n.record.logicalSize,
        modifiedAt: n.record.modifiedAt ?? null,
        ownerSid: n.record.ownerSid ?? null,
      }));
  }

  /**
   * Records for a set of node ids, in the order they were asked for. Used by
   * the mock operations engine to resolve a selection the same way the Rust
   * service resolves one against the scan database.
   */
  nodesByIds(
    scanId: string,
    nodeIds: number[],
  ): {
    nodeId: number;
    displayPath: string;
    name: string;
    size: number;
    isDirectory: boolean;
    objectType: ObjectType;
    relative: string;
    hasIdentity: boolean;
  }[] {
    const { summary, tree } = this.open(scanId);
    const byId = new Map(tree.nodes.map((n) => [n.record.nodeId, n]));
    const root = summary.displayPath.replace(/[\\/]+$/, "");
    return nodeIds.flatMap((id) => {
      const node = byId.get(id);
      if (!node) return [];
      const displayPath = node.record.displayPath;
      const relative = displayPath.startsWith(root)
        ? displayPath.slice(root.length).replace(/^[\\/]+/, "")
        : node.record.name;
      return [
        {
          nodeId: id,
          displayPath,
          name: node.record.name,
          size: node.record.logicalSize,
          isDirectory: !isFile(node),
          objectType: node.record.objectType,
          relative,
          hasIdentity: node.record.fileIdentity != null,
        },
      ];
    });
  }

  scanErrors(scanId: string, page: PageRequest): Page<ScanErrorEntry> {
    const { tree, ready } = this.open(scanId);
    const p = clampPage(page);
    return {
      items: tree.errors.slice(p.offset, p.offset + p.limit).map((e) => ({ ...e })),
      offset: p.offset,
      total: tree.errors.length,
      partial: !ready,
    };
  }
}
