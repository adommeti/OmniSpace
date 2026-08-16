import type { AppError } from "../errors";
import type { AppInfo } from "./app";
import type { ScanPhase, ScanProgress, ScanState, TargetKind } from "./scans";

/**
 * Scan-engine diagnostics (PRD FR-1400). Mirrors
 * `src-tauri/src/diagnostics/mod.rs` (`ScanDiagnostics`),
 * `src-tauri/src/scan/governor.rs` (`ResourceSnapshot`) and
 * `src-tauri/src/scan/orchestrator.rs` (`ScanSessionSnapshot`).
 *
 * Counters, budgets and throughput only — never credentials or file contents.
 */
export interface BudgetSnapshot {
  capacity: number;
  inUse: number;
  available: number;
  /** Times a scan had to wait for this budget since start-up. */
  waits: number;
}

export interface ResourceSnapshot {
  /** Concurrency slots: how many scans may run at once. */
  admission: BudgetSnapshot;
  /** Enumeration workers shared by every scan. */
  metadataWorkers: BudgetSnapshot;
  /** Of which may be spent on SMB targets. */
  networkWorkers: BudgetSnapshot;
  /** Owner-SID resolution workers (separate budget). */
  ownerWorkers: BudgetSnapshot;
  maxWorkersPerScan: number;
  maxWorkersPerNetworkScan: number;
  maxRegisteredScans: number;
  batchSize: number;
  queueCapacityBatches: number;
}

/** Bounded-pipeline counters for one scan. */
export interface PipelineMetrics {
  batchesWritten: number;
  recordsWritten: number;
  errorsWritten: number;
  /** Highest observed occupancy of the scanner → writer queue. */
  peakQueueDepth: number;
  /** Times the scanner had to wait for the writer (backpressure). */
  backpressureWaits: number;
  progressEvents: number;
  elapsedMs: number;
  pausedMs: number;
  pauses: number;
  networkErrorStreak: number;
}

export interface ScanTargetInfo {
  displayPath: string;
  internalPath: string;
  targetKind: TargetKind;
  scanProfile: string;
}

/** Live view of one scan session. */
export interface ScanSessionSnapshot {
  scanId: string;
  displayName: string;
  target: ScanTargetInfo;
  state: ScanState;
  progress: ScanProgress;
  metrics: PipelineMetrics;
  /** Worker permits held right now (0 while queued, paused or finished). */
  workers: number;
  requestedWorkers: number;
  /** Waiting for a concurrency slot or for worker permits. */
  waitingForResources: boolean;
  network: boolean;
  pausable: boolean;
  pauseRequested: boolean;
  pausedMs: number;
  recordsPerSecond: number;
  bytesPerSecond: number;
  /** Unix ms of the last lifecycle heartbeat written to the catalog. */
  heartbeatAt?: number;
  failure?: AppError;
}

export interface ScanDiagnostics {
  app: AppInfo;
  /** ISO-8601. */
  generatedAt: string;
  resources: ResourceSnapshot;
  sessions: ScanSessionSnapshot[];
  runningScans: number;
  queuedScans: number;
  pausedScans: number;
  recordsPerSecond: number;
  bytesPerSecond: number;
  peakQueueDepth: number;
  backpressureWaits: number;
}

export const PHASE_ORDER: readonly ScanPhase[] = [
  "queued",
  "enumerating",
  "aggregating",
  "enriching",
  "finalizing",
];
