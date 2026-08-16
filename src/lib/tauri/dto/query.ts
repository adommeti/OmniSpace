/**
 * Query-service DTOs. Mirror `src-tauri/src/query/mod.rs` plus the record and
 * aggregate types in `src-tauri/src/domain/records.rs` and
 * `src-tauri/src/domain/aggregates.rs`. All Rust structs serialise with
 * `rename_all = "camelCase"`; `NodeId` is a plain number, `ScanId` a string,
 * timestamps are unix milliseconds.
 */

/** Rust `ObjectType` (`records.rs`). */
export type ObjectType = "file" | "directory" | "reparsePoint" | "other";

/** Rust `FileRecord` (`records.rs`). Nullable fields are `null`, never omitted. */
export interface FileRecord {
  nodeId: number;
  parentId: number | null;
  /** Distance from the scan root (root = 0). */
  depth: number;
  name: string;
  displayPath: string;
  objectType: ObjectType;
  logicalSize: number;
  /** `null` when unavailable; the UI must show "Unavailable", not logical size. */
  allocatedSize: number | null;
  /** Unix milliseconds. */
  createdAt: number | null;
  /** Unix milliseconds. */
  modifiedAt: number | null;
  /** Raw Win32 file attribute bits where available. */
  attributes: number | null;
  reparseTag: number | null;
  ownerSid: string | null;
  /** Volume-scoped identity bytes (e.g. NTFS file id). */
  fileIdentity: number[] | null;
  hardLinkCount: number | null;
}

/** Rust `DirectoryStats` (`aggregates.rs`): recursive rollup for one directory. */
export interface DirectoryStats {
  nodeId: number;
  fileCount: number;
  /** Sub-directories, recursive (excludes the directory itself). */
  folderCount: number;
  logicalBytes: number;
  /** Sum of known allocated sizes only. */
  allocatedBytesKnown: number;
  /** Files whose allocated size is unavailable. */
  allocatedUnknownCount: number;
  /** Scan errors attached to this directory or any descendant. */
  errorCount: number;
  /** Newest file modification time in the subtree (unix ms). */
  newestModifiedAt: number | null;
}

/** Rust `ExtensionStat` (`aggregates.rs`). */
export interface ExtensionStat {
  /** Lower-case extension without the dot; `null` for files without one. */
  extension: string | null;
  fileCount: number;
  logicalBytes: number;
  allocatedBytesKnown: number;
  allocatedUnknownCount: number;
}

/** Rust `AgeBucket` (`aggregates.rs`, PRD FR-500). */
export interface AgeBucket {
  /** Inclusive lower bound in days; `0` for the newest bucket. */
  minAgeDays: number;
  /** Exclusive upper bound in days; `null` for the oldest bucket. */
  maxAgeDays: number | null;
  fileCount: number;
  logicalBytes: number;
  allocatedBytesKnown: number;
  allocatedUnknownCount: number;
}

/** Rust `OwnerStat` (`aggregates.rs`, PRD FR-404). */
export interface OwnerStat {
  /** Raw SID string; `null` groups files whose owner was not collected. */
  ownerSid: string | null;
  /**
   * `DOMAIN\name` from the scan's cached SID resolution; `null` when the SID
   * could not be resolved (deleted account, unreachable domain). The SID
   * itself stays visible.
   */
  ownerName: string | null;
  fileCount: number;
  logicalBytes: number;
  allocatedBytesKnown: number;
  allocatedUnknownCount: number;
  /** Bytes in files older than the requested staleness threshold. */
  staleLogicalBytes: number;
  staleFileCount: number;
}

export type SortDirection = "asc" | "desc";

export type NodeSortKey =
  "name" | "logicalSize" | "allocatedSize" | "modifiedAt" | "createdAt" | "extension" | "path";

export interface SortSpec {
  key: NodeSortKey;
  direction: SortDirection;
}

/** Rust `MAX_PAGE_SIZE`; larger `PageRequest.limit` values are clamped. */
export const MAX_PAGE_SIZE = 1000;

/** Rust `MAX_BREAKDOWN_LIMIT`; larger breakdown limits are clamped. */
export const MAX_BREAKDOWN_LIMIT = 500;

/** Rust `DEFAULT_AGE_THRESHOLDS_DAYS`. */
export const DEFAULT_AGE_THRESHOLDS_DAYS: readonly number[] = [30, 90, 365, 730];

export interface PageRequest {
  offset: number;
  limit: number;
}

export interface Page<T> {
  items: T[];
  offset: number;
  /** Total matching rows when cheaply known. */
  total: number | null;
  /** True while the underlying scan is still running (partial data). */
  partial: boolean;
}

/** Rust `NodeEntry`: stored record plus derived extension and directory rollup. */
export interface NodeEntry {
  node: FileRecord;
  /** Lower-case extension without the dot; `null` for none / directories. */
  extension: string | null;
  /** Present for directories once the scan finalized its aggregates. */
  stats?: DirectoryStats;
  /** Errors attached to this node (rolled up for directories with stats). */
  errorCount: number;
}

/** Rust `ScopeSummary`: rollup for a whole scan or a subtree. */
/**
 * Rust `HardLinkStats` (PRD FR-304). Every path entry stays a row and counts
 * toward the entry/logical totals; `extra*` is what a physical
 * (deduplicated-by-identity) interpretation would subtract. Only exact when
 * `unresolvedEntries === 0`.
 */
export interface HardLinkStats {
  /** File entries reporting a link count above one. */
  linkEntries: number;
  /** Multi-link entries without a usable identity (cannot be deduplicated). */
  unresolvedEntries: number;
  /** Entries beyond the first per identity within the scope. */
  extraEntries: number;
  extraLogicalBytes: number;
  extraAllocatedBytes: number;
}

export interface ScopeSummary {
  scanId: string;
  nodeId: number | null;
  fileCount: number;
  folderCount: number;
  logicalBytes: number;
  allocatedBytesKnown: number;
  /** Files whose allocated size is unavailable; `> 0` means "Unavailable" for the total. */
  allocatedUnknownCount: number;
  errorCount: number;
  newestModifiedAt: number | null;
  /** Zeros while the scan is still partial (computed from the finalized index). */
  hardLinks: HardLinkStats;
  partial: boolean;
}

/**
 * Rust `NodeFilter` (PRD FR-600). AND-composed; every field defaults on the
 * Rust side (`#[serde(default)]`), so all are optional here. Empty arrays mean
 * "no restriction".
 */
export interface NodeFilter {
  /** Restrict to descendants of this directory. */
  scope?: number | null;
  pathContains?: string | null;
  pathStartsWith?: string | null;
  nameContains?: string | null;
  /** Lower-case extensions without dot; `""` selects files without one. */
  extensions?: string[];
  /** Empty = files, directories and reparse points alike. */
  objectTypes?: ObjectType[];
  minLogicalSize?: number | null;
  maxLogicalSize?: number | null;
  minAllocatedSize?: number | null;
  maxAllocatedSize?: number | null;
  /** Unix milliseconds, inclusive. */
  modifiedAfter?: number | null;
  /** Unix milliseconds, exclusive. */
  modifiedBefore?: number | null;
  createdAfter?: number | null;
  createdBefore?: number | null;
  ownerSids?: string[];
  /** `true` = only nodes with scan errors; `false` = only without. */
  hasErrors?: boolean | null;
}

export interface SearchRequest {
  filter: NodeFilter;
  sort: SortSpec;
  page: PageRequest;
  /** Defaults to `false` on the Rust side. */
  includeTotals?: boolean;
}

export interface SearchTotals {
  matched: number;
  logicalBytes: number;
  allocatedBytesKnown: number;
  allocatedUnknownCount: number;
}

export interface SearchResult {
  page: Page<NodeEntry>;
  /** Only present when `SearchRequest.includeTotals` was set. */
  totals?: SearchTotals;
}

export interface AgeBreakdownRequest {
  scope?: number | null;
  /** Ascending bucket boundaries in days; defaults to `DEFAULT_AGE_THRESHOLDS_DAYS`. */
  thresholdsDays?: number[];
  /** Reference time (unix ms) supplied by the caller for determinism. */
  now: number;
}

export interface AgeBreakdown {
  buckets: AgeBucket[];
  /** Files without a modification timestamp. */
  unknownFileCount: number;
  unknownLogicalBytes: number;
  partial: boolean;
}

export interface OwnerBreakdownRequest {
  scope?: number | null;
  /** Files modified before `now - staleAfterDays` count as stale. */
  staleAfterDays: number;
  now: number;
  limit: number;
}

export interface Breakdown<T> {
  items: T[];
  partial: boolean;
}

/** Rust `ScanErrorEntry`: one row of `scan_errors`. */
export interface ScanErrorEntry {
  errorId: number;
  nodeId: number | null;
  path: string;
  phase: string;
  osCode: number | null;
  message: string;
}
