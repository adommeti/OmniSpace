import type {
  AppError,
  ScanEvent,
  ScanOptions,
  ScanProgress,
  ScanSummary,
  TargetKind,
} from "@/lib/tauri";
import { isActiveScan } from "@/lib/tauri";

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
    private readonly maxConcurrent: () => number,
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
    });
    this.emit("state", summary);
    this.promoteQueued();
    return cloneSummary(summary);
  }

  /** Returns false when the scan is not active (no-op). */
  cancel(scanId: string): boolean {
    const scan = this.scans.get(scanId);
    if (!scan || !isActiveScan(scan.summary)) return false;
    if (scan.summary.state === "queued") {
      this.finish(scan, "cancelled");
      return true;
    }
    if (scan.summary.state !== "cancelling") {
      scan.summary.state = "cancelling";
      scan.cancelTicks = 0;
      this.emit("state", scan.summary);
    }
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

  private promoteQueued(): void {
    let running = [...this.scans.values()].filter(
      (s) => s.summary.state === "running" || s.summary.state === "cancelling",
    ).length;
    for (const scan of this.scans.values()) {
      if (running >= this.maxConcurrent()) break;
      if (scan.summary.state !== "queued") continue;
      scan.summary.state = "running";
      scan.summary.startedAt = this.now().toISOString();
      if (scan.summary.progress) scan.summary.progress.phase = "enumerating";
      running += 1;
      this.emit("state", scan.summary);
    }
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

function cloneSummary(summary: ScanSummary): ScanSummary {
  const progress: ScanProgress | undefined = summary.progress ? { ...summary.progress } : undefined;
  return { ...summary, progress, failure: summary.failure ? { ...summary.failure } : undefined };
}
