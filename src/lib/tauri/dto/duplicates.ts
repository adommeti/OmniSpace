import type { Page, PageRequest } from "./query";

/** Lifecycle of a duplicate-detection run. Mirrors Rust `DuplicateRunState`. */
export type DuplicateRunState =
  "running" | "completed" | "completedWithErrors" | "cancelled" | "failed";

/** Stage the engine is in. Mirrors Rust `DuplicatePhase`. */
export type DuplicatePhase = "candidates" | "fingerprinting" | "hashing" | "verifying" | "grouping";

/** Why a candidate never reached a group. Mirrors Rust `DuplicateFailureKind`. */
export type DuplicateFailureKind =
  "inaccessible" | "missing" | "changed" | "readError" | "verifyMismatch";

export type DuplicatePerformancePreset = "low" | "balanced" | "maximum";

export const ACTIVE_DUPLICATE_STATES = ["running"] as const satisfies readonly DuplicateRunState[];

export function isActiveDuplicateRun(run: { state: DuplicateRunState }): boolean {
  return (ACTIVE_DUPLICATE_STATES as readonly DuplicateRunState[]).includes(run.state);
}

/** One scan, optionally narrowed to a subtree. */
export interface DuplicateScope {
  scanId: string;
  /** `null` covers the whole scan. */
  nodeId: number | null;
}

export interface DuplicateRunConfig {
  scopes: DuplicateScope[];
  /** Files below this size are never candidates. */
  minSizeBytes: number;
  /** Stage B: head/tail sampling where it can save a full read. */
  fingerprint: boolean;
  /** Stage D: byte-for-byte verification (high assurance). */
  verifyBytes: boolean;
  performancePreset: DuplicatePerformancePreset;
}

export const DEFAULT_DUPLICATE_CONFIG: Omit<DuplicateRunConfig, "scopes"> = {
  minSizeBytes: 1024 * 1024,
  fingerprint: true,
  verifyBytes: false,
  performancePreset: "balanced",
};

/** Mirrors `MAX_SCOPES_PER_RUN` in src-tauri/src/duplicates/config.rs. */
export const MAX_DUPLICATE_SCOPES = 32;

/** Live counters. Every field is monotonic within a run. */
export interface DuplicateProgress {
  candidateFiles: number;
  candidateBytes: number;
  hashedFiles: number;
  bytesRead: number;
  failureCount: number;
  groupCount: number;
  duplicateFiles: number;
  redundantBytes: number;
}

/** A run as listed and polled. Flattens the Rust catalog row plus progress. */
export interface DuplicateRun extends DuplicateProgress {
  runId: string;
  state: DuplicateRunState;
  /** Unix milliseconds. */
  startedAt: number;
  completedAt?: number | null;
  scopeSummary: string;
  scopeCount: number;
  minSizeBytes: number;
  verifyBytes: boolean;
  algorithm: string;
  dbFile: string;
  failure?: { code: string; message: string } | null;
  /** Present only while the run is active. */
  phase?: DuplicatePhase | null;
}

/** A confirmed group: contents proven identical. */
export interface DuplicateGroup {
  groupId: number;
  /** Hex SHA-256 of the contents. */
  contentHash: string;
  size: number;
  memberCount: number;
  totalBytes: number;
  /**
   * What keeping a single copy would free. Hard links to the same bytes count
   * once, so this is recoverable space — not a deletion recommendation.
   */
  redundantBytes: number;
  /** Stage D compared the members byte for byte. */
  verified: boolean;
}

export interface DuplicateFile {
  groupId: number;
  scanId: string;
  nodeId: number;
  displayPath: string;
  size: number;
  modifiedAt?: number | null;
  ownerSid?: string | null;
}

export interface DuplicateFailure {
  scanId: string;
  nodeId?: number | null;
  displayPath: string;
  kind: DuplicateFailureKind;
  osCode?: number | null;
  message: string;
}

export interface StartDuplicateRunRequest {
  config: DuplicateRunConfig;
}

export type DuplicateEventKind = "progress" | "state";

export interface DuplicateEvent {
  kind: DuplicateEventKind;
  runId: string;
  /** The run as it stands, flattened exactly like `DuplicateRun`. */
  summary: DuplicateRun;
}

export type DuplicateGroupPage = Page<DuplicateGroup>;
export type DuplicateFilePage = Page<DuplicateFile>;
export type DuplicateFailurePage = Page<DuplicateFailure>;
export type { Page, PageRequest };
