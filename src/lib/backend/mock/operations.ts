import type {
  CollisionPolicy,
  ItemIssue,
  ItemOutcome,
  ObjectType,
  OperationCapabilities,
  OperationEvent,
  OperationItemRecord,
  OperationKind,
  OperationKindId,
  OperationPlan,
  OperationPreview,
  OperationRecord,
  OperationState,
  Page,
  PageRequest,
  PreviewItem,
  Recoverability,
  Revalidation,
  VolumeKind,
} from "@/lib/tauri";
import {
  AppErrorException,
  everyCopySelectedWarning,
  fullySelectedGroups,
  planGroupKey,
  removesOriginals,
} from "@/lib/tauri";
import { isSameOrInside, recycleBinFor, shareOf } from "@/lib/validation/paths";

/** What the mock needs from the scan side to resolve a selection. */
export interface MockOperationSource {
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
  }[];
  markScansStale(scanIds: string[], at: number): void;
  /** Drive-type answer for one letter, mirroring `recycle::platform_drive_kind`. */
  driveKind(letter: string): VolumeKind;
  /** Throws Error(code) like the duplicates engine: DUPLICATE_RUN_NOT_FOUND | DUPLICATE_GROUP_NOT_FOUND. */
  groupMemberCount(runId: string, groupId: number): number;
}

interface ResolvedItem {
  scanId: string;
  nodeId: number;
  displayPath: string;
  name: string;
  size: number;
  isDirectory: boolean;
  objectType: ObjectType;
  relative: string;
  hasIdentity: boolean;
  destinationPath: string | null;
  issue: ItemIssue | null;
}

interface Prepared {
  operationId: string;
  plan: OperationPlan;
  items: ResolvedItem[];
  preview: OperationPreview;
}

interface RunState {
  record: OperationRecord;
  items: OperationItemRecord[];
  resolved: ResolvedItem[];
  cursor: number;
  cancelled: boolean;
}

/** Items processed per simulated tick. */
const ITEMS_PER_TICK = 25;
const MAX_PREPARED = 8;
/** Rust twin: MAX_GROUP_REFS_PER_OPERATION in src-tauri/src/operations/plan.rs. */
const MAX_GROUP_REFS = 10_000;
/** Rust twin: MAX_ITEMS_PER_OPERATION in src-tauri/src/operations/plan.rs. */
const MAX_ITEMS = 10_000;

/**
 * The mock impersonates the shipping Windows product -- drive letters,
 * `C:\\`/UNC paths, a Recycle Bin, `platform: "windows"` in diagnostics -- so
 * it reports the Windows answer, not the answer for the Mac or Linux box the
 * dev build is running on. Rust twin: `revalidation_strength()` in
 * src-tauri/src/operations/identity.rs, which yields `sizeAndTime` off
 * Windows (issue #10).
 */
const PLATFORM_REVALIDATION: Revalidation = "fileIdentity";

/**
 * What this specific preview can promise, not just what the platform is
 * capable of: a Quick-profile scan (or Custom with the identity toggle off)
 * leaves a file node without `fileIdentity`, and the real revalidation
 * compares identity only when the scan row also recorded one. Filtered on
 * `objectType === "file"`, not `!isDirectory`: a reparse point (junction)
 * always carries `hasIdentity: false` in the mock seed, and counting it here
 * would downgrade the preview even though `revalidate` never checks its
 * identity. Rust twin: `preview_revalidation` in
 * src-tauri/src/operations/identity.rs, which filters on
 * `ObjectType::File`.
 */
function previewRevalidation(items: ResolvedItem[]): Revalidation {
  const everyFileHasIdentity = items
    .filter((i) => i.objectType === "file")
    .every((i) => i.hasIdentity);
  return PLATFORM_REVALIDATION === "fileIdentity" && everyFileHasIdentity
    ? "fileIdentity"
    : "sizeAndTime";
}

/**
 * Deterministic hash of a path, so the same mock file always behaves the same
 * way across reloads. The mock has no filesystem, so it uses this to stand in
 * for the conditions a real run meets: an object that changed since the scan,
 * and one the OS refuses.
 */
function pathSeed(path: string): number {
  let h = 2_166_136_261;
  for (let i = 0; i < path.length; i += 1) {
    h ^= path.charCodeAt(i);
    h = Math.imul(h, 16_777_619) >>> 0;
  }
  return h;
}

function joinPath(dir: string, name: string): string {
  const sep = dir.includes("\\") || /^[A-Za-z]:/.test(dir) ? "\\" : "/";
  return `${dir.replace(/[\\/]+$/, "")}${sep}${name}`;
}

function utcDate(ms: number): string {
  return new Date(ms).toISOString().slice(0, 10);
}

/** A plan refusal carrying the Rust code *and* wording, so `operationError` can hand both through. */
function refuse(code: string, message: string): never {
  throw new AppErrorException({ code, category: "validation", message, retryable: false });
}

/** Rust twin: validate_file_name in src-tauri/src/operations/plan.rs. */
function validateFileName(name: string): void {
  const trimmed = name.trim();
  if (trimmed === "") refuse("INVALID_NAME", "Enter a name");
  if (trimmed === "." || trimmed === "..") refuse("INVALID_NAME", "Enter a real name");
  if (/[\\/:*?"<>|]/.test(trimmed)) {
    refuse("INVALID_NAME", 'A name cannot contain \\ / : * ? " < > |');
  }
  for (let i = 0; i < trimmed.length; i += 1) {
    if (trimmed.charCodeAt(i) < 0x20) {
      refuse("INVALID_NAME", "A name cannot contain control characters");
    }
  }
}

/**
 * Rust twin: validate_destination in src-tauri/src/operations/plan.rs. "Full
 * path" is decided by shape — drive-rooted (`D:\`, `D:/`) or `\\` UNC — the
 * way the Windows build's `Path::is_absolute` answers, so the mock and the
 * shipped backend agree (same reasoning as commit f1f44e2).
 */
function validateDestination(destination: string): void {
  if (destination.trim() === "") refuse("NO_DESTINATION", "Choose a destination");
  if (destination.includes("\0")) {
    refuse("INVALID_DESTINATION", "The destination path is not a valid path");
  }
  if (!/^[A-Za-z]:[\\/]/.test(destination) && !destination.startsWith("\\\\")) {
    refuse("INVALID_DESTINATION", "The destination must be a full path");
  }
  if (destination.split(/[\\/]/).includes("..")) {
    refuse("INVALID_DESTINATION", "The destination must not contain ..");
  }
}

/**
 * In-memory stand-in for the Rust operation service. It models the *shape* of
 * the flow — preview, confirm, revalidate, journal, mark stale — so the UI can
 * be built and tested without a filesystem. It never claims to have moved a
 * real file.
 */
export class MockOperationEngine {
  private readonly runs = new Map<string, RunState>();
  private readonly prepared: Prepared[] = [];
  private readonly listeners = new Set<(event: OperationEvent) => void>();
  /** Destinations this session already wrote to, so collisions are stable. */
  private readonly written = new Set<string>();
  private counter = 0;

  constructor(
    private readonly source: MockOperationSource,
    private readonly now: () => Date,
  ) {}

  onEvent(listener: (event: OperationEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  hasActiveOperations(): boolean {
    return [...this.runs.values()].some((r) => r.record.state === "running");
  }

  capabilities(forPath?: string): OperationCapabilities {
    const base = forPath?.match(/^(\\\\[^\\]+\\[^\\]+|[A-Za-z]:)/)?.[1];
    return {
      recycleBin: true,
      backend: "mock",
      maxItems: 10_000,
      suggestedQuarantineRoot: base ? `${base}\\.omnispace-quarantine` : undefined,
    };
  }

  preview(plan: OperationPlan): OperationPreview {
    if (plan.items.length === 0) refuse("NO_OPERATION_ITEMS", "Select at least one item");
    if (plan.items.length > MAX_ITEMS) {
      refuse("TOO_MANY_OPERATION_ITEMS", `At most ${MAX_ITEMS} items in one operation`);
    }
    const groups = plan.groups ?? [];
    if (
      groups.length > MAX_GROUP_REFS ||
      groups.reduce((n, g) => n + g.items.length, 0) > MAX_GROUP_REFS
    ) {
      refuse(
        "TOO_MANY_OPERATION_GROUPS",
        `At most ${MAX_GROUP_REFS} duplicate group members in one operation`,
      );
    }
    for (const group of groups) {
      if (!/^[A-Za-z0-9_-]{1,64}$/.test(group.runId)) {
        refuse(
          "INVALID_DUPLICATE_RUN_ID",
          "Run id must be 1-64 ASCII alphanumeric, '-' or '_' characters",
        );
      }
    }
    const seen = new Set<string>();
    for (const item of plan.items) {
      const key = `${item.scanId}:${item.nodeId}`;
      if (seen.has(key)) {
        refuse("OPERATION_ITEM_REPEATED", "The same item appears twice in one operation");
      }
      seen.add(key);
    }
    switch (plan.kind.kind) {
      case "rename":
        if (plan.items.length !== 1) {
          refuse("RENAME_NEEDS_ONE_ITEM", "Rename applies to a single item");
        }
        validateFileName(plan.kind.newName);
        break;
      case "copy":
      case "move":
      case "archiveZip":
        validateDestination(plan.kind.destination);
        break;
      case "quarantine":
        validateDestination(plan.kind.quarantineRoot);
        break;
      case "recycle":
      case "permanentDelete":
        break;
    }

    const byScan = new Map<string, number[]>();
    for (const item of plan.items) {
      const list = byScan.get(item.scanId) ?? [];
      list.push(item.nodeId);
      byScan.set(item.scanId, list);
    }
    const now = this.now().getTime();
    const items: ResolvedItem[] = [];
    for (const [scanId, ids] of byScan) {
      for (const node of this.source.nodesByIds(scanId, ids)) {
        const destinationPath = this.destinationFor(plan.kind, node, now);
        const seed = pathSeed(node.displayPath);
        let issue: ItemIssue | null = null;
        if (
          plan.kind.kind === "recycle" &&
          recycleBinFor(node.displayPath, (l) => this.source.driveKind(l)) === "absent"
        ) {
          // No Recycle Bin on a share, a mapped drive or a device path; say
          // so at preview so the confirmation counts these items out
          // (mirrors recycle::recycle_bin_for, issue #86).
          issue = "unsupported";
        } else if (
          plan.kind.kind === "quarantine" &&
          isSameOrInside(plan.kind.quarantineRoot, node.displayPath)
        ) {
          // Quarantining something already in quarantine would nest it one
          // level deeper (mirrors quarantine::is_inside, issue #96).
          issue = "unsupported";
        } else if (destinationPath !== null && this.written.has(destinationPath)) {
          issue = "collision";
        } else if (seed % 23 === 0) issue = null; // surfaces at execution, as a real change would
        items.push({
          scanId,
          nodeId: node.nodeId,
          displayPath: node.displayPath,
          name: node.name,
          size: node.size,
          isDirectory: node.isDirectory,
          objectType: node.objectType,
          relative: node.relative,
          hasIdentity: node.hasIdentity,
          destinationPath,
          issue,
        });
      }
    }
    if (items.length === 0) throw new Error("NODE_NOT_FOUND");
    const memberCounts = this.groupMemberCounts(plan);

    this.counter += 1;
    const operationId = `op-${now.toString(16)}-${this.counter}`;
    const preview = this.describe(operationId, plan, items, memberCounts);
    this.prepared.push({ operationId, plan, items, preview });
    while (this.prepared.length > MAX_PREPARED) this.prepared.shift();
    return preview;
  }

  discard(operationId: string): void {
    const index = this.prepared.findIndex((p) => p.operationId === operationId);
    if (index >= 0) this.prepared.splice(index, 1);
  }

  execute(operationId: string): OperationRecord {
    const index = this.prepared.findIndex((p) => p.operationId === operationId);
    if (index < 0) throw new Error("OPERATION_NOT_PREVIEWED");
    if (this.hasActiveOperations()) throw new Error("OPERATION_ALREADY_RUNNING");
    const [prepared] = this.prepared.splice(index, 1);
    if (!prepared) throw new Error("OPERATION_NOT_PREVIEWED");

    const startedAt = this.now().getTime();
    const record: OperationRecord = {
      operationId,
      kind: prepared.plan.kind,
      state: "running",
      collisionPolicy: prepared.plan.collisionPolicy,
      startedAt,
      completedAt: null,
      sourceSummary: prepared.preview.sourceSummary,
      destination: prepared.preview.destination ?? null,
      initiatedBy: prepared.plan.initiatedBy,
      scanIds: prepared.preview.scanIds,
      totalItems: prepared.items.length,
      processedItems: 0,
      succeeded: 0,
      skipped: 0,
      failed: 0,
      totalBytes: prepared.preview.totalBytes,
      bytesDone: 0,
    };
    this.runs.set(operationId, {
      record,
      resolved: prepared.items,
      cursor: 0,
      cancelled: false,
      items: prepared.items.map((item) => ({
        itemId: 0,
        scanId: item.scanId,
        nodeId: item.nodeId,
        sourcePath: item.displayPath,
        destinationPath: item.destinationPath,
        size: item.size,
        outcome: "pending" as ItemOutcome,
        completedAt: null,
      })),
    });
    this.emit("state", record);
    return { ...record };
  }

  cancel(operationId: string): void {
    const run = this.runs.get(operationId);
    if (!run || run.record.state !== "running") throw new Error("OPERATION_NOT_RUNNING");
    run.cancelled = true;
  }

  get(operationId: string): OperationRecord {
    const run = this.runs.get(operationId);
    if (!run) throw new Error("OPERATION_NOT_FOUND");
    return { ...run.record };
  }

  list(limit = 100): OperationRecord[] {
    return [...this.runs.values()]
      .map((r) => ({ ...r.record }))
      .sort((a, b) => b.startedAt - a.startedAt)
      .slice(0, Math.max(1, limit));
  }

  itemsPage(operationId: string, page: PageRequest): Page<OperationItemRecord> {
    const run = this.runs.get(operationId);
    if (!run) throw new Error("OPERATION_NOT_FOUND");
    const limit = Math.min(Math.max(1, page.limit), 1_000);
    const offset = Math.max(0, page.offset);
    return {
      items: run.items
        .slice(offset, offset + limit)
        .map((i, n) => ({ ...i, itemId: offset + n + 1 })),
      offset,
      total: run.items.length,
      partial: run.record.state === "running",
    };
  }

  delete(operationId: string): void {
    const run = this.runs.get(operationId);
    if (!run) throw new Error("OPERATION_NOT_FOUND");
    if (run.record.state === "running") throw new Error("OPERATION_RUNNING");
    this.runs.delete(operationId);
  }

  /** Advance every running operation by one simulated step. */
  tick(steps = 1): void {
    for (let i = 0; i < steps; i += 1) {
      for (const run of this.runs.values()) {
        if (run.record.state === "running") this.step(run);
      }
    }
  }

  dispose(): void {
    this.listeners.clear();
  }

  // ----- internals ---------------------------------------------------------

  private step(run: RunState): void {
    if (run.cancelled) {
      for (let i = run.cursor; i < run.items.length; i += 1) {
        const row = run.items[i];
        if (!row) continue;
        row.outcome = "skipped";
        row.issue = "cancelled";
        row.message = "Cancelled before this item was reached";
        row.completedAt = this.now().getTime();
      }
      run.cursor = run.items.length;
      this.finish(run, "cancelled");
      return;
    }

    const end = Math.min(run.cursor + ITEMS_PER_TICK, run.items.length);
    for (; run.cursor < end; run.cursor += 1) {
      const item = run.resolved[run.cursor];
      const row = run.items[run.cursor];
      if (!item || !row) continue;
      const outcome = this.simulate(run, item);
      row.outcome = outcome.outcome;
      row.issue = outcome.issue;
      row.message = outcome.message;
      row.completedAt = this.now().getTime();
      run.record.processedItems += 1;
      if (outcome.outcome === "succeeded") {
        run.record.succeeded += 1;
        run.record.bytesDone += item.size;
        if (item.destinationPath) this.written.add(item.destinationPath);
      } else if (outcome.outcome === "skipped") {
        run.record.skipped += 1;
      } else {
        run.record.failed += 1;
      }
    }
    this.emit("progress", run.record);
    if (run.cursor >= run.items.length) {
      this.finish(
        run,
        run.record.failed > 0 || run.record.skipped > 0 ? "completedWithErrors" : "completed",
      );
    }
  }

  /**
   * Stand-in for revalidate-then-mutate. Deterministic by path so the same
   * dev tree always shows the same mix of outcomes.
   */
  private simulate(
    run: RunState,
    item: ResolvedItem,
  ): { outcome: ItemOutcome; issue?: ItemIssue; message?: string } {
    if (item.issue === "unsupported") {
      return {
        outcome: "failed",
        issue: "unsupported",
        message: "This item cannot take part in this operation",
      };
    }
    if (item.issue === "collision" && run.record.collisionPolicy === "skip") {
      return {
        outcome: "skipped",
        issue: "collision",
        message: "Something with that name is already there",
      };
    }
    const seed = pathSeed(item.displayPath);
    if (seed % 23 === 0) {
      return {
        outcome: "skipped",
        issue: "changed",
        message: "The file was modified after the scan",
      };
    }
    if (seed % 31 === 0) {
      return {
        outcome: "failed",
        issue: "inaccessible",
        message: "The file is in use by another program",
      };
    }
    return { outcome: "succeeded" };
  }

  private finish(run: RunState, state: OperationState): void {
    run.record.state = state;
    run.record.completedAt = this.now().getTime();
    if (run.record.succeeded > 0) {
      this.source.markScansStale(run.record.scanIds, run.record.completedAt);
    }
    this.emit("state", run.record);
  }

  private destinationFor(
    kind: OperationKind,
    node: { name: string; relative: string },
    now: number,
  ): string | null {
    switch (kind.kind) {
      case "copy":
      case "move":
        return joinPath(kind.destination, node.name);
      case "rename":
        return kind.newName;
      case "quarantine":
        return joinPath(joinPath(kind.quarantineRoot, utcDate(now)), node.relative || node.name);
      case "archiveZip":
      case "recycle":
      case "permanentDelete":
        return null;
    }
  }

  /**
   * True member count for every (run, group) the plan names. Rust twin:
   * `OperationManager::group_member_counts` in src-tauri/src/operations/service.rs.
   */
  private groupMemberCounts(plan: OperationPlan): Map<string, number> {
    const counts = new Map<string, number>();
    for (const group of plan.groups ?? []) {
      const key = planGroupKey(group);
      if (counts.has(key)) continue;
      try {
        counts.set(key, this.source.groupMemberCount(group.runId, group.groupId));
      } catch (error) {
        const code = error instanceof Error ? error.message : "";
        if (code === "DUPLICATE_RUN_NOT_FOUND") refuse(code, "No such duplicate run");
        if (code === "DUPLICATE_GROUP_NOT_FOUND") {
          refuse(code, "No such duplicate group in this run");
        }
        throw error;
      }
    }
    return counts;
  }

  private describe(
    operationId: string,
    plan: OperationPlan,
    items: ResolvedItem[],
    memberCounts: ReadonlyMap<string, number>,
  ): OperationPreview {
    const collisions = items.filter((i) => i.issue === "collision").length;
    const unsupported = items.filter((i) => i.issue === "unsupported").length;
    const destination = destinationOf(plan.kind);
    // Mirrors `describe()` in service.rs: a UNC share on either side, not
    // "no Recycle Bin" (mapped drives surface through `unsupported` instead).
    const network =
      items.some((i) => shareOf(i.displayPath) !== null) ||
      (destination !== null && shareOf(destination) !== null);
    const warnings: string[] = [];
    if (collisions > 0) {
      warnings.push(
        plan.collisionPolicy === "skip"
          ? `${collisions} destination name(s) are already taken and will be left alone`
          : `${collisions} item(s) will be written under a new name`,
      );
    }
    if (plan.kind.kind === "recycle" && network) {
      warnings.push(
        "Network locations have no Recycle Bin; those items will be refused rather than deleted.",
      );
    }
    if (plan.kind.kind === "permanentDelete") {
      warnings.push("Permanently deleted items cannot be restored by OmniSpace or by Windows.");
    }
    if (unsupported > 0) {
      warnings.push(`${unsupported} item(s) cannot take part in this operation`);
    }
    const everyCopy = fullySelectedGroups(plan, memberCounts);
    if (removesOriginals(plan.kind.kind) && everyCopy > 0) {
      warnings.push(everyCopySelectedWarning(everyCopy));
    }
    const scanIds = [...new Set(items.map((i) => i.scanId))];
    return {
      operationId,
      kind: plan.kind,
      collisionPolicy: plan.collisionPolicy,
      itemCount: items.length,
      directoryCount: items.filter((i) => i.isDirectory).length,
      totalBytes: items.reduce((a, i) => a + i.size, 0),
      sourceSummary: summarise(items),
      destination,
      collisions,
      missing: 0,
      unsupported,
      recoverability: recoverabilityOf(plan.kind.kind),
      revalidation: previewRevalidation(items),
      network,
      warnings,
      items: items.slice(0, 200).map((i): PreviewItem => ({
        scanId: i.scanId,
        nodeId: i.nodeId,
        displayPath: i.displayPath,
        destinationPath: i.destinationPath,
        size: i.size,
        isDirectory: i.isDirectory,
        issue: i.issue ?? undefined,
      })),
      scanIds,
    };
  }

  private emit(kind: "progress" | "state", record: OperationRecord): void {
    const event: OperationEvent = { kind, operation: { ...record } };
    for (const listener of this.listeners) listener(event);
  }
}

function destinationOf(kind: OperationKind): string | null {
  switch (kind.kind) {
    case "copy":
    case "move":
    case "archiveZip":
      return kind.destination;
    case "quarantine":
      return kind.quarantineRoot;
    default:
      return null;
  }
}

function recoverabilityOf(kind: OperationKindId): Recoverability {
  if (!removesOriginals(kind)) return "nothingRemoved";
  if (kind === "recycle") return "osRecycleBin";
  if (kind === "permanentDelete") return "notRecoverable";
  return "movedElsewhere";
}

function summarise(items: ResolvedItem[]): string {
  const first = items[0];
  if (!first) return "";
  if (items.length === 1) return first.displayPath;
  const parent = first.displayPath.replace(/[\\/][^\\/]+$/, "");
  return `${items.length} item(s) under ${parent}`;
}

export type { CollisionPolicy };
