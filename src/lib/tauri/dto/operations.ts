/**
 * Manual file operations (PRD FR-900). Mirrors `src-tauri/src/domain/operations.rs`
 * and `src-tauri/src/operations/{plan,api}.rs`.
 *
 * The AI never sees these types: nothing in the assistant surface may build,
 * preview or execute a plan.
 */
import type { Page, PageRequest } from "./query";

/** Discriminated union matching the Rust `OperationKind`. */
export type OperationKind =
  | { kind: "copy"; destination: string }
  | { kind: "move"; destination: string }
  | { kind: "rename"; newName: string }
  | { kind: "archiveZip"; destination: string }
  | { kind: "recycle" }
  | { kind: "quarantine"; quarantineRoot: string }
  | { kind: "permanentDelete" };

export type OperationKindId = OperationKind["kind"];

export type CollisionPolicy = "skip" | "keepBoth" | "overwrite";

export type OperationState =
  "ready" | "running" | "completed" | "completedWithErrors" | "cancelled" | "failed";

export type ItemOutcome = "pending" | "succeeded" | "skipped" | "failed";

export type ItemIssue =
  | "missing"
  | "changed"
  | "replaced"
  | "inaccessible"
  | "collision"
  | "unsupported"
  | "failedIo"
  | "copiedNotRemoved"
  | "cancelled";

/** How much of an operation can be undone, and by whom. */
export type Recoverability =
  "nothingRemoved" | "osRecycleBin" | "movedElsewhere" | "notRecoverable";

/** Which comparison revalidation runs right before each item is touched. */
export type Revalidation = "fileIdentity" | "sizeAndTime";

export const ACTIVE_OPERATION_STATES = [
  "ready",
  "running",
] as const satisfies readonly OperationState[];

export function isActiveOperation(state: OperationState): boolean {
  return (ACTIVE_OPERATION_STATES as readonly OperationState[]).includes(state);
}

/**
 * Operations that remove the object from where the user left it. The UI uses
 * this to decide how much confirmation an action needs — never to decide on
 * the user's behalf.
 */
export function removesOriginals(kind: OperationKindId): boolean {
  return (
    kind === "move" || kind === "recycle" || kind === "quarantine" || kind === "permanentDelete"
  );
}

export interface OperationItemRef {
  scanId: string;
  nodeId: number;
}

/**
 * One duplicate group the selection touches. Mirrors Rust `PlanGroup`: which
 * run's group and the selected refs in it; membership is read server-side.
 */
export interface OperationPlanGroup {
  runId: string;
  groupId: number;
  items: OperationItemRef[];
}

/** Key a group's true member count is looked up by. Rust twin: `GroupKey`. */
export function planGroupKey(group: Pick<OperationPlanGroup, "runId" | "groupId">): string {
  return `${group.runId}:${group.groupId}`;
}

export interface OperationPlan {
  kind: OperationKind;
  items: OperationItemRef[];
  collisionPolicy: CollisionPolicy;
  /** Which UI affordance started this; recorded in the journal. */
  initiatedBy: string;
  /** Duplicate groups the items came from; omitted by every other view. */
  groups?: OperationPlanGroup[];
}

function refKey(ref: OperationItemRef): string {
  return `${ref.scanId}:${ref.nodeId}`;
}

/**
 * How many distinct duplicate groups in `plan.groups` have every member
 * inside `plan.items`, using the true member counts the caller already read
 * from the run store. Same rule as Rust
 * `OperationPlan::fully_selected_groups`: a group's refs that are not in the
 * plan's items are simply ignored, and a group whose key is missing from
 * `memberCounts` (or whose count is 0) never counts. Two groups sharing the
 * same `(runId, groupId)` count once.
 */
export function fullySelectedGroups(
  plan: Pick<OperationPlan, "items" | "groups">,
  memberCounts: ReadonlyMap<string, number>,
): number {
  const selected = new Set(plan.items.map(refKey));
  const qualifying = (plan.groups ?? []).filter((group) => {
    const count = memberCounts.get(planGroupKey(group)) ?? 0;
    if (count <= 0) return false;
    const inPlan = new Set(group.items.filter((i) => selected.has(refKey(i))).map(refKey));
    return inPlan.size >= count;
  });
  return new Set(qualifying.map(planGroupKey)).size;
}

/**
 * Wording of the Rust preview warning, kept in step for the mock and the UI.
 * Rust twin: `every_copy_selected_warning` in `src-tauri/src/operations/service.rs`.
 */
export function everyCopySelectedWarning(groups: number): string {
  const noun = groups === 1 ? "duplicate group" : "duplicate groups";
  return `Every copy in ${groups} ${noun} is selected. Nothing of those files would stay where it is.`;
}

export interface PreviewItem {
  scanId: string;
  nodeId: number;
  displayPath: string;
  destinationPath?: string | null;
  size: number;
  isDirectory: boolean;
  issue?: ItemIssue;
}

/** Everything the confirmation UI needs, without shipping the whole batch. */
export interface OperationPreview {
  operationId: string;
  kind: OperationKind;
  collisionPolicy: CollisionPolicy;
  itemCount: number;
  directoryCount: number;
  totalBytes: number;
  sourceSummary: string;
  destination?: string | null;
  collisions: number;
  missing: number;
  unsupported: number;
  recoverability: Recoverability;
  revalidation: Revalidation;
  network: boolean;
  warnings: string[];
  /** A bounded sample, not the batch. */
  items: PreviewItem[];
  scanIds: string[];
}

export interface OperationProgress {
  totalItems: number;
  processedItems: number;
  succeeded: number;
  skipped: number;
  failed: number;
  totalBytes: number;
  bytesDone: number;
}

/** A journal row (PRD FR-906), with live counters while the batch runs. */
export interface OperationRecord extends OperationProgress {
  operationId: string;
  kind: OperationKind;
  state: OperationState;
  collisionPolicy: CollisionPolicy;
  startedAt: number;
  completedAt?: number | null;
  sourceSummary: string;
  destination?: string | null;
  initiatedBy: string;
  scanIds: string[];
  failure?: { code: string; message: string } | null;
}

export interface OperationItemRecord {
  itemId: number;
  scanId: string;
  nodeId: number;
  sourcePath: string;
  destinationPath?: string | null;
  size: number;
  outcome: ItemOutcome;
  issue?: ItemIssue;
  osCode?: number;
  message?: string;
  completedAt?: number | null;
}

/** What this build can do, so the UI hides what it cannot offer. */
export interface OperationCapabilities {
  recycleBin: boolean;
  backend: string;
  maxItems: number;
  suggestedQuarantineRoot?: string;
}

/** One quarantine prompt row (`resolve_quarantine_roots`): the items on one share or local drive. */
export interface QuarantineRootEntry {
  /** `\\server\share` (lowercase), or `null` for a local drive. */
  share: string | null;
  root: string;
  /** No Settings entry covers this share; `root` is the suggestion. */
  suggested: boolean;
  items: OperationItemRef[];
}

/** `folder` opens a folder picker; `archive` a save dialog for a `.zip`. */
export type DestinationPickKind = "folder" | "archive";

export type OperationEventKind = "progress" | "state";

export interface OperationEvent {
  kind: OperationEventKind;
  operation: OperationRecord;
}

export type OperationItemPage = Page<OperationItemRecord>;
export type { Page, PageRequest };

export const DEFAULT_COLLISION_POLICY: CollisionPolicy = "skip";

/**
 * Labels used wherever an operation is named. Kept in one place so a menu, a
 * confirmation and a journal row never disagree about what an action is called.
 */
export const OPERATION_LABELS = {
  copy: "Copy",
  move: "Move",
  rename: "Rename",
  archiveZip: "Archive to ZIP",
  recycle: "Recycle Bin",
  quarantine: "Quarantine",
  permanentDelete: "Permanent delete",
} as const satisfies Record<OperationKindId, string>;

/**
 * Visual weight, per UX_SPEC §12. Quarantine and Recycle must never be styled
 * like a permanent delete.
 */
export const OPERATION_TONE = {
  copy: "neutral",
  move: "caution",
  rename: "caution",
  archiveZip: "neutral",
  recycle: "warning",
  quarantine: "warning",
  permanentDelete: "destructive",
} as const satisfies Record<OperationKindId, "neutral" | "caution" | "warning" | "destructive">;

export type OperationTone = (typeof OPERATION_TONE)[OperationKindId];
