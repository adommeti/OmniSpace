import type { AppError } from "../errors";

/**
 * Scan DTOs. Mirror `src-tauri/src/domain/scan.rs` (`ScanState`, `ScanPhase`,
 * `ScanProgress`, `TargetKind`, `ScanProfile`, `ScanOptions`) and the
 * `ScanSummary` shape returned by `list_scans` / `get_scan`.
 */
export type ScanState =
  | "queued"
  | "running"
  /** Enumeration parked by the user; the scan holds no worker permits. */
  | "paused"
  | "cancelling"
  | "cancelled"
  | "completed"
  | "completedWithErrors"
  | "failed"
  | "stale";

export type ScanPhase = "queued" | "enumerating" | "aggregating" | "enriching" | "finalizing";

export type TargetKind = "localVolume" | "localFolder" | "uncPath" | "mappedDrive";

export type ScanSource = "local" | "imported";

/** PRD FR-205 scan profiles. */
export type ScanProfileId = "quick" | "standard" | "admin" | "custom";

export const SCAN_PROFILES: readonly ScanProfileId[] = ["quick", "standard", "admin", "custom"];

/** PRD FR-303 reparse traversal policy. */
export type ReparsePolicy = "never" | "mountPointsOnly" | "always";

export const REPARSE_POLICIES: readonly ReparsePolicy[] = ["never", "mountPointsOnly", "always"];

/** PRD FR-1300 worker-budget presets. */
export type PerformancePreset = "low" | "balanced" | "maximum";

export const PERFORMANCE_PRESETS: readonly PerformancePreset[] = ["low", "balanced", "maximum"];

/**
 * Fully-resolved scan options sent with `start_scans`. Mirrors Rust
 * `ScanOptions` minus internal batch/worker knobs the orchestrator owns.
 */
export interface ScanOptions {
  profile: ScanProfileId;
  collectOwner: boolean;
  collectAllocatedSize: boolean;
  collectReparseMetadata: boolean;
  collectFileIdentity: boolean;
  reparsePolicy: ReparsePolicy;
  performancePreset: PerformancePreset;
  /** Path/glob exclusions, one entry each; validated by the backend. */
  exclusions: string[];
}

export interface ScanProgress {
  phase: ScanPhase;
  filesSeen: number;
  foldersSeen: number;
  logicalBytes: number;
  allocatedBytes: number;
  recordsCommitted: number;
  errors: number;
  /** Nodes visited by the owner-enrichment pass (`enriching` phase only). */
  enrichedNodes?: number;
  currentPath?: string;
}

export interface ScanSummary {
  scanId: string;
  displayName: string;
  displayPath: string;
  targetKind: TargetKind;
  state: ScanState;
  source: ScanSource;
  profile: ScanProfileId;
  /** ISO-8601. */
  startedAt: string;
  /** ISO-8601; unset while running. */
  completedAt?: string;
  fileCount: number;
  folderCount: number;
  logicalBytes: number;
  /** `null` when unavailable for the target/filesystem (never substituted). */
  allocatedBytes: number | null;
  errorCount: number;
  /** Present only while the scan is active. */
  progress?: ScanProgress;
  /** Estimated total objects for phase progress; unknown for first-time scans. */
  estimatedObjects?: number;
  /** A pause was requested and the scanner has not parked yet. */
  pauseRequested?: boolean;
  /** Set when `state === "failed"`. */
  failure?: AppError;
  /**
   * ISO-8601 UTC. Set when a file operation changed something this scan
   * indexed: the results are still readable, they are just no longer a
   * description of the disk (PRD FR-906).
   */
  staleAt?: string;
}

/** One target in a `start_scans` request. */
export interface ScanTargetRequest {
  displayPath: string;
  targetKind: TargetKind;
  /** Friendly name; defaults to a derived label when empty. */
  displayName?: string;
  /** Persist as a saved location (PRD FR-103). Never persists credentials. */
  saveLocation: boolean;
}

export interface StartScansRequest {
  targets: ScanTargetRequest[];
  options: ScanOptions;
}

export interface StartedScan {
  scanId: string;
  displayPath: string;
}

export interface RejectedScanTarget {
  displayPath: string;
  error: AppError;
}

/** Per-target outcome: some targets can start while others are rejected. */
export interface StartScansResponse {
  started: StartedScan[];
  rejected: RejectedScanTarget[];
}

/** Payload of `scan://state` and `scan://progress` events. */
export interface ScanEvent {
  kind: "progress" | "state";
  scan: ScanSummary;
}

export const ACTIVE_SCAN_STATES: ReadonlySet<ScanState> = new Set([
  "queued",
  "running",
  "paused",
  "cancelling",
]);

export function isActiveScan(scan: Pick<ScanSummary, "state">): boolean {
  return ACTIVE_SCAN_STATES.has(scan.state);
}

/**
 * Whether the UI should offer "pause". The backend refuses a pause once the
 * scan has stopped enumerating (`SCAN_NOT_PAUSABLE`), so the control is only
 * shown while it can actually be honoured.
 */
export function canPauseScan(scan: Pick<ScanSummary, "state" | "progress">): boolean {
  return (
    scan.state === "running" &&
    (scan.progress?.phase === "enumerating" || scan.progress?.phase === "queued")
  );
}
