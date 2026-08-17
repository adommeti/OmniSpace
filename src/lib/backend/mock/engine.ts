import type {
  AppError,
  PipelineMetrics,
  ResourceSnapshot,
  ScanEvent,
  ScanOptions,
  ScanProgress,
  ScanSessionSnapshot,
  ScanSummary,
  TargetKind,
} from "@/lib/tauri";
import { isActiveScan } from "@/lib/tauri";

/** Mirrors the Rust governor's shape closely enough to drive the dashboard. */
export interface MockResourceConfig {
  /** Scans that may run at once (the rest stay queued). */
  maxConcurrentScans: number;
  /** Enumeration workers shared by every scan. */
  metadataWorkers: number;
  ownerWorkers: number;
  networkWorkers: number;
  maxWorkersPerScan: number;
  maxWorkersPerNetworkScan: number;
  batchSize: number;
  queueCapacityBatches: number;
}

/** Deterministic 32-bit hash so the same path always simulates the same tree. */
export function hashString(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

interface SimulatedTree {
  /** Total objects the scan will discover. */
  totalObjects: number;
  avgFileBytes: number;
  /** Fraction of objects that are folders. */
  folderRatio: number;
  /** Errors injected per enumeration tick (0 = none). */
  errorsPerTick: number;
  /** Allocated size is unavailable on some targets (SMB without alloc info). */
  allocatedAvailable: boolean;
}

function simulateTree(displayPath: string, kind: TargetKind, options: ScanOptions): SimulatedTree {
  const h = hashString(displayPath);
  const jitter = 0.7 + (h % 1000) / 1600; // 0.7 .. 1.32
  const base =
    kind === "uncPath"
      ? 3_800_000
      : kind === "mappedDrive"
        ? 1_900_000
        : kind === "localVolume"
          ? 1_600_000
          : 180_000;
  const isNetwork = kind === "uncPath" || kind === "mappedDrive";
  const lower = displayPath.toLowerCase();
  const errorsPerTick = lower.includes("home$") ? 40 : isNetwork ? 3 : lower.includes("d:") ? 1 : 0;
  return {
    totalObjects: Math.round(base * jitter),
    avgFileBytes: 120_000 + (h % 900_000),
    folderRatio: 0.07,
    errorsPerTick,
    allocatedAvailable: options.collectAllocatedSize && !isNetwork,
  };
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
];

function syntheticPath(root: string, step: number): string {
  const depth = 2 + (step % 4);
  const parts: string[] = [];
  for (let i = 0; i < depth; i++) {
    parts.push(FOLDER_WORDS[(step * 7 + i * 3) % FOLDER_WORDS.length] ?? "data");
  }
  const sep = root.endsWith("\\") ? "" : "\\";
  return `${root}${sep}${parts.join("\\")}`;
}

interface InternalScan {
  summary: ScanSummary;
  tree: SimulatedTree;
  /** Objects discovered per enumeration tick. */
  rate: number;
  collectOwner: boolean;
  /** Ticks spent in the current non-enumeration phase. */
  phaseTicks: number;
  /** Ticks since cancel requested. */
  cancelTicks: number;
  /** When set, the scan fails after `failAfterTicks` ticks. */
  failure?: { after: number; error: AppError };
  ticks: number;
  /** Per-scan offset so concurrent scans show different synthetic paths. */
  pathSeed: number;
  network: boolean;
  /** Worker permits held (0 while queued or paused, like the Rust governor). */
  workers: number;
  requestedWorkers: number;
  startedMs: number;
  pausedMs: number;
  pausedSince?: number;
  pauses: number;
  batches: number;
  peakQueueDepth: number;
  backpressureWaits: number;
  progressEvents: number;
}

export interface StartSpec {
  scanId: string;
  displayName: string;
  displayPath: string;
  targetKind: TargetKind;
  options: ScanOptions;
  /** Known object count from a previous scan of the same path (enables % progress). */
  estimatedObjects?: number;
  /** Fail deterministically after a couple of ticks (e.g. access denied at root). */
  failure?: AppError;
}

const RATE_BY_PRESET: Record<ScanOptions["performancePreset"], number> = {
  low: 0.5,
  balanced: 1,
  maximum: 1.6,
};

/**
 * Deterministic in-memory scan simulator. One instance owns every mock scan;
 * `tick()` advances all active scans by one step and emits bounded events.
 * No timers live here — the mock backend drives ticks so tests stay explicit.
 */
export class MockScanEngine {
  private readonly scans = new Map<string, InternalScan>();
  private readonly listeners = new Set<(event: ScanEvent) => void>();

  constructor(
    private readonly now: () => Date,
    private readonly resources: () => MockResourceConfig,
    seed: readonly ScanSummary[] = [],
  ) {
    for (const summary of seed) {
      const options: ScanOptions = {
        profile: summary.profile,
        collectOwner: summary.profile === "admin",
        collectAllocatedSize: summary.profile !== "quick",
        collectReparseMetadata: summary.profile !== "quick",
        collectFileIdentity: summary.profile !== "quick",
        reparsePolicy: "never",
        performancePreset: "balanced",
        exclusions: [],
      };
      const tree = simulateTree(summary.displayPath, summary.targetKind, options);
      // Seeded active scans continue from their recorded counts.
      tree.totalObjects = Math.max(
        tree.totalObjects,
        summary.estimatedObjects ?? 0,
        Math.round((summary.fileCount + summary.folderCount) * 1.25),
      );
      tree.allocatedAvailable = summary.allocatedBytes !== null;
      this.scans.set(summary.scanId, {
        summary: { ...summary },
        tree,
        rate: Math.round(tree.totalObjects / 40),
        collectOwner: options.collectOwner,
        phaseTicks: 0,
        cancelTicks: 0,
        ticks: 0,
        pathSeed: hashString(summary.displayPath) % 13,
        ...runtimeDefaults(summary, this.now().getTime()),
      });
    }
  }

  onEvent(listener: (event: ScanEvent) => void): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  list(): ScanSummary[] {
    return [...this.scans.values()].map((s) => cloneSummary(s.summary));
  }

  get(scanId: string): ScanSummary | undefined {
    const scan = this.scans.get(scanId);
    return scan ? cloneSummary(scan.summary) : undefined;
  }

  /**
   * Mark scans whose results a file operation invalidated (PRD FR-906). The
   * scan stays readable; it simply stops being current.
   */
  markStale(scanIds: string[], at: number): void {
    const stamp = new Date(at).toISOString();
    for (const scanId of scanIds) {
      const scan = this.scans.get(scanId);
      if (scan) scan.summary.staleAt = stamp;
    }
  }

  hasActiveScans(): boolean {
    return [...this.scans.values()].some((s) => isActiveScan(s.summary));
  }

  activeCount(): number {
    return [...this.scans.values()].filter((s) => isActiveScan(s.summary)).length;
  }

  isPathActive(displayPath: string): boolean {
    const needle = displayPath.toLowerCase();
    return [...this.scans.values()].some(
      (s) => isActiveScan(s.summary) && s.summary.displayPath.toLowerCase() === needle,
    );
  }

  /** Last completed object count for a path, used to make re-scans determinate. */
  knownObjectCount(displayPath: string): number | undefined {
    const needle = displayPath.toLowerCase();
    let best: number | undefined;
    for (const s of this.scans.values()) {
      const done = s.summary.state === "completed" || s.summary.state === "completedWithErrors";
      if (done && s.summary.displayPath.toLowerCase() === needle) {
        best = s.summary.fileCount + s.summary.folderCount;
      }
    }
    return best;
  }

  /**
   * Register an already-finished scan directly, bypassing the running-scan
   * simulator. Used by the mock import/export engine: an imported `.omniscan`
   * installs as a complete offline snapshot, it never "runs".
   */
  installImported(summary: ScanSummary): ScanSummary {
    const tree: SimulatedTree = {
      totalObjects: summary.fileCount + summary.folderCount,
      avgFileBytes: 0,
      folderRatio: 0,
      errorsPerTick: 0,
      allocatedAvailable: summary.allocatedBytes !== null,
    };
    this.scans.set(summary.scanId, {
      summary: { ...summary },
      tree,
      rate: 0,
      collectOwner: false,
      phaseTicks: 0,
      cancelTicks: 0,
      ticks: 0,
      pathSeed: 0,
      ...runtimeDefaults(summary, this.now().getTime()),
    });
    this.emit("state", summary);
    return cloneSummary(summary);
  }

  start(spec: StartSpec): ScanSummary {
    const tree = simulateTree(spec.displayPath, spec.targetKind, spec.options);
    if (spec.estimatedObjects) tree.totalObjects = spec.estimatedObjects;
    const isNetwork = spec.targetKind === "uncPath" || spec.targetKind === "mappedDrive";
    const rate = Math.round(
      (tree.totalObjects / 30) *
        RATE_BY_PRESET[spec.options.performancePreset] *
        (isNetwork ? 0.6 : 1),
    );
    const summary: ScanSummary = {
      scanId: spec.scanId,
      displayName: spec.displayName,
      displayPath: spec.displayPath,
      targetKind: spec.targetKind,
      state: "queued",
      source: "local",
      profile: spec.options.profile,
      startedAt: this.now().toISOString(),
      fileCount: 0,
      folderCount: 0,
      logicalBytes: 0,
      allocatedBytes: tree.allocatedAvailable ? 0 : null,
      errorCount: 0,
      estimatedObjects: spec.estimatedObjects,
      progress: {
        phase: "queued",
        filesSeen: 0,
        foldersSeen: 0,
        logicalBytes: 0,
        allocatedBytes: 0,
        recordsCommitted: 0,
        errors: 0,
      },
    };
    this.scans.set(spec.scanId, {
      summary,
      tree,
      rate: Math.max(rate, 1),
      collectOwner: spec.options.collectOwner,
      phaseTicks: 0,
      cancelTicks: 0,
      ticks: 0,
      pathSeed: hashString(spec.displayPath) % 13,
      failure: spec.failure ? { after: 2, error: spec.failure } : undefined,
      ...runtimeDefaults(summary, this.now().getTime()),
      requestedWorkers: Math.max(1, RATE_BY_PRESET[spec.options.performancePreset] * 2),
    });
    this.emit("state", summary);
    this.promoteQueued();
    return cloneSummary(summary);
  }

  /** Returns false when the scan is not active (no-op). */
  cancel(scanId: string): boolean {
    const scan = this.scans.get(scanId);
    if (!scan || !isActiveScan(scan.summary)) return false;
    if (scan.summary.state === "queued" || scan.summary.state === "paused") {
      this.releaseWorkers(scan);
      this.finish(scan, "cancelled");
      this.promoteQueued();
      return true;
    }
    if (scan.summary.state !== "cancelling") {
      scan.summary.state = "cancelling";
      scan.cancelTicks = 0;
      this.emit("state", scan.summary);
    }
    return true;
  }

  /**
   * Park an enumerating scan. Like the Rust orchestrator it only works while
   * the scan is still enumerating, and the parked scan gives its worker
   * permits and its concurrency slot back.
   */
  pause(scanId: string): ScanSummary {
    const scan = this.scans.get(scanId);
    if (!scan) throw new Error("SCAN_NOT_FOUND");
    if (scan.summary.state === "paused") return cloneSummary(scan.summary);
    if (scan.summary.state !== "running" || scan.summary.progress?.phase !== "enumerating") {
      throw new Error("SCAN_NOT_PAUSABLE");
    }
    this.releaseWorkers(scan);
    scan.pauses += 1;
    scan.pausedSince = this.now().getTime();
    scan.summary.state = "paused";
    delete scan.summary.pauseRequested;
    this.emit("state", scan.summary);
    // The freed slot goes to whoever is waiting.
    this.promoteQueued();
    return cloneSummary(scan.summary);
  }

  resume(scanId: string): ScanSummary {
    const scan = this.scans.get(scanId);
    if (!scan) throw new Error("SCAN_NOT_FOUND");
    if (scan.summary.state !== "paused") throw new Error("SCAN_NOT_PAUSED");
    if (scan.pausedSince !== undefined) {
      scan.pausedMs += this.now().getTime() - scan.pausedSince;
      scan.pausedSince = undefined;
    }
    // Re-queues: it runs again as soon as the machine has room.
    scan.summary.state = "queued";
    this.emit("state", scan.summary);
    this.promoteQueued();
    return cloneSummary(scan.summary);
  }

  /**
   * Development/test hook: pretend the target share went away. The scan keeps
   * everything committed so far and ends `completedWithErrors` with a
   * retryable `TARGET_DISCONNECTED` failure, exactly like the Rust watchdog.
   */
  simulateDisconnect(scanId: string): boolean {
    const scan = this.scans.get(scanId);
    if (!scan || !isActiveScan(scan.summary)) return false;
    const path = scan.summary.displayPath;
    scan.summary.failure = {
      code: "TARGET_DISCONNECTED",
      category: "network",
      message: `Lost the connection to ${path} while scanning`,
      details:
        "Everything scanned before the interruption was kept. Reconnect and scan again to complete it.",
      retryable: true,
      path,
      osCode: 64,
    };
    if (scan.summary.progress) scan.summary.progress.errors += 8;
    this.releaseWorkers(scan);
    this.finish(scan, "completedWithErrors");
    this.promoteQueued();
    return true;
  }

  /** Advance every active scan by one simulated step. */
  tick(): void {
    for (const scan of this.scans.values()) {
      if (!isActiveScan(scan.summary)) continue;
      scan.ticks += 1;
      this.step(scan);
    }
    this.promoteQueued();
  }

  /**
   * Admission + the same fairness rule as the Rust governor: a promoted scan
   * is guaranteed one worker and may take more only while one permit stays
   * free for every still-empty scan slot.
   */
  private promoteQueued(): void {
    const config = this.resources();
    const runningScans = () =>
      [...this.scans.values()].filter(
        (s) => s.summary.state === "running" || s.summary.state === "cancelling",
      );
    let running = runningScans().length;
    for (const scan of this.scans.values()) {
      if (running >= config.maxConcurrentScans) break;
      if (scan.summary.state !== "queued") continue;
      running += 1;
      const used = runningScans().reduce((total, s) => total + s.workers, 0);
      const available = Math.max(0, config.metadataWorkers - used);
      const emptySlots = Math.max(0, config.maxConcurrentScans - running);
      const cap = scan.network
        ? Math.min(config.maxWorkersPerNetworkScan, config.networkWorkers)
        : config.maxWorkersPerScan;
      const wanted = Math.min(scan.requestedWorkers, cap);
      scan.workers = Math.max(1, Math.min(wanted, Math.max(1, available - emptySlots)));
      scan.summary.state = "running";
      if (scan.summary.progress) scan.summary.progress.phase = "enumerating";
      this.emit("state", scan.summary);
    }
  }

  private releaseWorkers(scan: InternalScan): void {
    scan.workers = 0;
  }

  /** Non-secret budget snapshot for the dashboard/diagnostics. */
  resourceSnapshot(): ResourceSnapshot {
    const config = this.resources();
    const sessions = [...this.scans.values()];
    const running = sessions.filter(
      (s) => s.summary.state === "running" || s.summary.state === "cancelling",
    );
    const metadataUsed = running.reduce((total, s) => total + s.workers, 0);
    const networkUsed = running.filter((s) => s.network).reduce((total, s) => total + s.workers, 0);
    const ownerUsed = running.filter(
      (s) => s.collectOwner && s.summary.progress?.phase === "enriching",
    ).length;
    const budget = (capacity: number, inUse: number, waits: number) => ({
      capacity,
      inUse: Math.min(inUse, capacity),
      available: Math.max(0, capacity - inUse),
      waits,
    });
    const queued = sessions.filter((s) => s.summary.state === "queued").length;
    return {
      admission: budget(config.maxConcurrentScans, running.length, queued),
      metadataWorkers: budget(config.metadataWorkers, metadataUsed, queued),
      networkWorkers: budget(config.networkWorkers, networkUsed, 0),
      ownerWorkers: budget(config.ownerWorkers, ownerUsed, 0),
      maxWorkersPerScan: config.maxWorkersPerScan,
      maxWorkersPerNetworkScan: config.maxWorkersPerNetworkScan,
      maxRegisteredScans: 16,
      batchSize: config.batchSize,
      queueCapacityBatches: config.queueCapacityBatches,
    };
  }

  /** One entry per live session, mirroring `ScanSessionSnapshot` in Rust. */
  sessions(): ScanSessionSnapshot[] {
    const nowMs = this.now().getTime();
    return [...this.scans.values()].map((scan) => {
      const pausedMs = scan.pausedMs + (scan.pausedSince ? nowMs - scan.pausedSince : 0);
      const workingMs = Math.max(1, nowMs - scan.startedMs - pausedMs);
      const progress = scan.summary.progress ?? {
        phase: "finalizing" as const,
        filesSeen: scan.summary.fileCount,
        foldersSeen: scan.summary.folderCount,
        logicalBytes: scan.summary.logicalBytes,
        allocatedBytes: scan.summary.allocatedBytes ?? 0,
        recordsCommitted: scan.summary.fileCount + scan.summary.folderCount,
        errors: scan.summary.errorCount,
      };
      const metrics: PipelineMetrics = {
        batchesWritten: scan.batches,
        recordsWritten: progress.recordsCommitted,
        errorsWritten: progress.errors,
        peakQueueDepth: scan.peakQueueDepth,
        backpressureWaits: scan.backpressureWaits,
        progressEvents: scan.progressEvents,
        elapsedMs: Math.max(0, nowMs - scan.startedMs),
        pausedMs,
        pauses: scan.pauses,
        networkErrorStreak: scan.summary.failure?.code === "TARGET_DISCONNECTED" ? 8 : 0,
      };
      return {
        scanId: scan.summary.scanId,
        displayName: scan.summary.displayName,
        target: {
          displayPath: scan.summary.displayPath,
          internalPath: `\\?\${scan.summary.displayPath}`,
          targetKind: scan.summary.targetKind,
          scanProfile: scan.summary.profile,
        },
        state: scan.summary.state,
        progress,
        metrics,
        workers: scan.workers,
        requestedWorkers: scan.requestedWorkers,
        waitingForResources: scan.summary.state === "queued",
        network: scan.network,
        pausable: scan.summary.state === "running" && progress.phase === "enumerating",
        pauseRequested: scan.summary.pauseRequested ?? false,
        pausedMs,
        recordsPerSecond: (progress.recordsCommitted * 1_000) / workingMs,
        bytesPerSecond: (progress.logicalBytes * 1_000) / workingMs,
        heartbeatAt: nowMs,
        failure: scan.summary.failure,
      };
    });
  }

  private step(scan: InternalScan): void {
    const { summary } = scan;
    if (summary.state === "cancelling") {
      scan.cancelTicks += 1;
      if (scan.cancelTicks >= 2) this.finish(scan, "cancelled");
      return;
    }
    if (summary.state !== "running") return;
    if (scan.failure && scan.ticks >= scan.failure.after) {
      summary.failure = scan.failure.error;
      summary.errorCount += 1;
      this.finish(scan, "failed");
      return;
    }
    const progress = summary.progress ?? {
      phase: "enumerating",
      filesSeen: summary.fileCount,
      foldersSeen: summary.folderCount,
      logicalBytes: summary.logicalBytes,
      allocatedBytes: summary.allocatedBytes ?? 0,
      recordsCommitted: summary.fileCount + summary.folderCount,
      errors: summary.errorCount,
    };
    summary.progress = progress;

    switch (progress.phase) {
      case "queued":
        progress.phase = "enumerating";
        break;
      case "enumerating": {
        const seen = progress.filesSeen + progress.foldersSeen;
        const remaining = scan.tree.totalObjects - seen;
        const step = Math.min(scan.rate, Math.max(remaining, 0));
        const folders = Math.round(step * scan.tree.folderRatio);
        const files = step - folders;
        progress.filesSeen += files;
        progress.foldersSeen += folders;
        progress.logicalBytes += files * scan.tree.avgFileBytes;
        if (scan.tree.allocatedAvailable) {
          progress.allocatedBytes = Math.round(progress.logicalBytes * 1.03);
        }
        progress.recordsCommitted = progress.filesSeen + progress.foldersSeen;
        progress.errors += scan.tree.errorsPerTick;
        const config = this.resources();
        scan.batches += Math.max(1, Math.ceil(step / Math.max(1, config.batchSize)));
        scan.peakQueueDepth = Math.min(
          config.queueCapacityBatches + 1,
          Math.max(scan.peakQueueDepth, scan.workers + 1),
        );
        // Network targets are the ones that make the writer wait.
        if (scan.network && scan.ticks % 3 === 0) scan.backpressureWaits += 1;
        progress.currentPath = syntheticPath(summary.displayPath, scan.ticks + scan.pathSeed);
        if (seen + step >= scan.tree.totalObjects) {
          progress.phase = "aggregating";
          progress.currentPath = undefined;
          scan.phaseTicks = 0;
        }
        break;
      }
      case "aggregating":
        scan.phaseTicks += 1;
        if (scan.phaseTicks >= 3) {
          progress.phase = scan.collectOwner ? "enriching" : "finalizing";
          scan.phaseTicks = 0;
        }
        break;
      case "enriching":
        scan.phaseTicks += 1;
        if (scan.phaseTicks >= 4) {
          progress.phase = "finalizing";
          scan.phaseTicks = 0;
        }
        break;
      case "finalizing":
        this.syncTotals(scan);
        this.finish(scan, progress.errors > 0 ? "completedWithErrors" : "completed");
        return;
    }
    this.syncTotals(scan);
    scan.progressEvents += 1;
    this.emit("progress", summary);
  }

  private syncTotals(scan: InternalScan): void {
    const p = scan.summary.progress;
    if (!p) return;
    scan.summary.fileCount = p.filesSeen;
    scan.summary.folderCount = p.foldersSeen;
    scan.summary.logicalBytes = p.logicalBytes;
    scan.summary.allocatedBytes = scan.tree.allocatedAvailable ? p.allocatedBytes : null;
    scan.summary.errorCount = p.errors;
  }

  private finish(scan: InternalScan, state: ScanSummary["state"]): void {
    this.syncTotals(scan);
    this.releaseWorkers(scan);
    if (scan.pausedSince !== undefined) {
      scan.pausedMs += this.now().getTime() - scan.pausedSince;
      scan.pausedSince = undefined;
    }
    scan.summary.state = state;
    scan.summary.completedAt = this.now().toISOString();
    delete scan.summary.progress;
    this.emit("state", scan.summary);
  }

  private emit(kind: ScanEvent["kind"], summary: ScanSummary): void {
    const event: ScanEvent = { kind, scan: cloneSummary(summary) };
    for (const listener of this.listeners) listener(event);
  }
}

/** Runtime counters a freshly registered/seeded scan starts with. */
function runtimeDefaults(
  summary: ScanSummary,
  nowMs: number,
): Pick<
  InternalScan,
  | "network"
  | "workers"
  | "requestedWorkers"
  | "startedMs"
  | "pausedMs"
  | "pauses"
  | "batches"
  | "peakQueueDepth"
  | "backpressureWaits"
  | "progressEvents"
> {
  const startedMs = Date.parse(summary.startedAt);
  return {
    network: summary.targetKind === "uncPath" || summary.targetKind === "mappedDrive",
    workers: summary.state === "running" ? 1 : 0,
    requestedWorkers: 2,
    startedMs: Number.isFinite(startedMs) ? startedMs : nowMs,
    pausedMs: 0,
    pauses: 0,
    batches: 0,
    peakQueueDepth: 0,
    backpressureWaits: 0,
    progressEvents: 0,
  };
}

function cloneSummary(summary: ScanSummary): ScanSummary {
  const progress: ScanProgress | undefined = summary.progress ? { ...summary.progress } : undefined;
  return { ...summary, progress, failure: summary.failure ? { ...summary.failure } : undefined };
}
