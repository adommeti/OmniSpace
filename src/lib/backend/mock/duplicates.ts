import type {
  DuplicateEvent,
  DuplicateFailure,
  DuplicateFile,
  DuplicateGroup,
  DuplicateRun,
  DuplicateRunConfig,
  DuplicateScope,
  Page,
  PageRequest,
} from "@/lib/tauri";
import { MAX_DUPLICATE_SCOPES, MAX_PAGE_SIZE } from "@/lib/tauri";

/** Mirrors `is_opaque_id` in src-tauri/src/db/paths.rs. */
const OPAQUE_ID = /^[A-Za-z0-9_-]{1,64}$/;

function isOpaqueId(id: string): boolean {
  return OPAQUE_ID.test(id);
}

/**
 * Simulated duplicate engine for browser preview, macOS/Linux development and
 * tests. It reproduces the Rust engine's *shape* — staged progress, cancellable
 * runs, recorded failures, paged groups — over the mock scan trees, which have
 * no file contents. "Identical content" is therefore a deterministic function
 * of size and name; it is a simulation, never evidence about real files.
 */

export interface MockDuplicateCandidate {
  scanId: string;
  nodeId: number;
  displayPath: string;
  size: number;
  modifiedAt: number | null;
  ownerSid: string | null;
}

export interface MockDuplicateSource {
  candidates(scanId: string, nodeId: number | null, minSizeBytes: number): MockDuplicateCandidate[];
  /** Ids of every ancestor directory of `nodeId`, root-first, including the
   * node itself. Mirrors Rust `resolve_scopes`'s ancestor walk. */
  ancestorIds(scanId: string, nodeId: number): number[];
}

/** Files per simulated tick, so a run takes a few frames like the real one. */
const HASHES_PER_TICK = 40;

interface RunState {
  run: DuplicateRun;
  config: DuplicateRunConfig;
  queue: MockDuplicateCandidate[];
  cursor: number;
  groups: DuplicateGroup[];
  files: DuplicateFile[];
  failures: DuplicateFailure[];
  cancelled: boolean;
}

/** Deterministic 32-bit string hash; stands in for file contents. */
function contentSeed(path: string): number {
  let h = 2166136261;
  for (let i = 0; i < path.length; i += 1) {
    h ^= path.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

function pseudoHash(candidate: MockDuplicateCandidate): string {
  // Same size + same low bits => "same contents". Three buckets per size keeps
  // some same-size files apart, which is the case the real stages exist for.
  const bucket = contentSeed(candidate.displayPath) % 3;
  return `${candidate.size.toString(16)}${bucket.toString(16)}`.padStart(16, "0").repeat(4);
}

function clampPage(page: PageRequest): PageRequest {
  return {
    offset: Math.max(0, Math.floor(page.offset) || 0),
    limit: Math.min(MAX_PAGE_SIZE, Math.max(1, Math.floor(page.limit) || 1)),
  };
}

function paged<T>(items: T[], page: PageRequest): Page<T> {
  const p = clampPage(page);
  return {
    items: items.slice(p.offset, p.offset + p.limit),
    offset: p.offset,
    total: items.length,
    partial: false,
  };
}

export class MockDuplicateEngine {
  private readonly runs = new Map<string, RunState>();
  private readonly listeners = new Set<(event: DuplicateEvent) => void>();
  private counter = 0;

  constructor(
    private readonly source: MockDuplicateSource,
    private readonly now: () => Date,
  ) {}

  onEvent(listener: (event: DuplicateEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  hasActiveRuns(): boolean {
    return [...this.runs.values()].some((r) => r.run.state === "running");
  }

  start(config: DuplicateRunConfig): DuplicateRun {
    // Refusals here follow the same order as Rust `DuplicateRunConfig::validated`
    // and `DuplicateManager::resolve_scopes`, so the two engines never disagree
    // on which problem a bad config gets reported for (issues #90, #91).
    if (config.scopes.length === 0) throw new Error("NO_DUPLICATE_SCOPES");
    if (config.scopes.length > MAX_DUPLICATE_SCOPES) throw new Error("TOO_MANY_DUPLICATE_SCOPES");

    const seen: DuplicateScope[] = [];
    for (const scope of config.scopes) {
      const nodeId = scope.nodeId ?? null;
      if (!isOpaqueId(scope.scanId)) throw new Error("INVALID_SCAN_ID");
      if (seen.some((s) => s.scanId === scope.scanId && s.nodeId === nodeId)) {
        throw new Error("DUPLICATE_SCOPE_REPEATED");
      }
      // A folder cannot be analysed together with the whole scan that
      // contains it. Folder-vs-ancestor-folder overlap needs the mock's
      // node tree and is checked below, once every scan id is known valid.
      if (seen.some((s) => s.scanId === scope.scanId && (s.nodeId === null || nodeId === null))) {
        throw new Error("OVERLAPPING_DUPLICATE_SCOPES");
      }
      seen.push({ scanId: scope.scanId, nodeId });
    }
    const subtrees: { scanId: string; nodeId: number; chain: number[] }[] = [];
    for (const scope of config.scopes) {
      if (scope.nodeId === null || scope.nodeId === undefined) continue;
      const nodeId = scope.nodeId;
      const chain = this.source.ancestorIds(scope.scanId, nodeId);
      if (
        subtrees.some(
          (s) =>
            s.scanId === scope.scanId && (chain.includes(s.nodeId) || s.chain.includes(nodeId)),
        )
      ) {
        throw new Error("OVERLAPPING_DUPLICATE_SCOPES");
      }
      subtrees.push({ scanId: scope.scanId, nodeId, chain });
    }

    if (this.hasActiveRuns()) throw new Error("DUPLICATE_RUN_IN_PROGRESS");

    this.counter += 1;
    const runId = `dup-${this.now().getTime().toString(16)}-${this.counter}`;
    const minSize = Math.max(1, config.minSizeBytes);
    const queue: MockDuplicateCandidate[] = [];
    for (const scope of config.scopes) {
      queue.push(...this.source.candidates(scope.scanId, scope.nodeId, minSize));
    }
    // Stage A: only sizes shared by at least two files survive.
    const bySize = new Map<number, number>();
    for (const c of queue) bySize.set(c.size, (bySize.get(c.size) ?? 0) + 1);
    const candidates = queue.filter((c) => (bySize.get(c.size) ?? 0) > 1);

    const run: DuplicateRun = {
      runId,
      state: "running",
      startedAt: this.now().getTime(),
      completedAt: null,
      scopeSummary: config.scopes.map((s) => s.scanId).join("; "),
      scopeCount: config.scopes.length,
      minSizeBytes: minSize,
      verifyBytes: config.verifyBytes,
      algorithm: "sha256",
      dbFile: `duplicates/${runId}.db`,
      failure: null,
      phase: "candidates",
      candidateFiles: candidates.length,
      candidateBytes: candidates.reduce((a, c) => a + c.size, 0),
      hashedFiles: 0,
      bytesRead: 0,
      failureCount: 0,
      groupCount: 0,
      duplicateFiles: 0,
      redundantBytes: 0,
    };
    this.runs.set(runId, {
      run,
      config,
      queue: candidates,
      cursor: 0,
      groups: [],
      files: [],
      failures: [],
      cancelled: false,
    });
    this.emit("state", runId);
    return { ...run };
  }

  /** Advance every running analysis by one simulated step. */
  tick(): void {
    for (const [runId, state] of this.runs) {
      if (state.run.state !== "running") continue;
      if (state.cancelled) {
        this.finish(runId, "cancelled");
        continue;
      }
      state.run.phase = state.config.verifyBytes ? "verifying" : "hashing";
      const end = Math.min(state.queue.length, state.cursor + HASHES_PER_TICK);
      for (let i = state.cursor; i < end; i += 1) {
        const candidate = state.queue[i];
        if (!candidate) continue;
        // A deterministic slice is unreadable, so the failure path has data.
        if (contentSeed(candidate.displayPath) % 97 === 0) {
          state.failures.push({
            scanId: candidate.scanId,
            nodeId: candidate.nodeId,
            displayPath: candidate.displayPath,
            kind: "inaccessible",
            osCode: 5,
            message: "Access is denied for your current Windows identity.",
          });
          state.run.failureCount += 1;
          continue;
        }
        state.run.hashedFiles += 1;
        state.run.bytesRead += candidate.size * (state.config.verifyBytes ? 2 : 1);
      }
      state.cursor = end;
      if (state.cursor >= state.queue.length) {
        this.group(state);
        this.finish(runId, state.run.failureCount > 0 ? "completedWithErrors" : "completed");
      } else {
        this.emit("progress", runId);
      }
    }
  }

  cancel(runId: string): void {
    const state = this.require(runId);
    if (state.run.state !== "running") return;
    state.cancelled = true;
  }

  get(runId: string): DuplicateRun {
    return { ...this.require(runId).run };
  }

  list(): DuplicateRun[] {
    return [...this.runs.values()]
      .map((s) => ({ ...s.run }))
      .sort((a, b) => b.startedAt - a.startedAt);
  }

  delete(runId: string): void {
    const state = this.require(runId);
    if (state.run.state === "running") throw new Error("DUPLICATE_RUN_ACTIVE");
    this.runs.delete(runId);
  }

  groupsPage(runId: string, page: PageRequest): Page<DuplicateGroup> {
    return paged(this.require(runId).groups, page);
  }

  groupFilesPage(runId: string, groupId: number, page: PageRequest): Page<DuplicateFile> {
    const state = this.require(runId);
    if (!state.groups.some((g) => g.groupId === groupId)) {
      throw new Error("DUPLICATE_GROUP_NOT_FOUND");
    }
    return paged(
      state.files.filter((f) => f.groupId === groupId),
      page,
    );
  }

  failuresPage(runId: string, page: PageRequest): Page<DuplicateFailure> {
    return paged(this.require(runId).failures, page);
  }

  /** The group's true member count. Rust twin: `DuplicateRunDb::group_member_count`. */
  groupMemberCount(runId: string, groupId: number): number {
    const state = this.require(runId);
    const group = state.groups.find((g) => g.groupId === groupId);
    if (!group) throw new Error("DUPLICATE_GROUP_NOT_FOUND");
    return group.memberCount;
  }

  dispose(): void {
    this.listeners.clear();
  }

  private require(runId: string): RunState {
    const state = this.runs.get(runId);
    if (!state) throw new Error("DUPLICATE_RUN_NOT_FOUND");
    return state;
  }

  /** Stage C/D result: only classes with more than one member are confirmed. */
  private group(state: RunState): void {
    const failed = new Set(state.failures.map((f) => `${f.scanId}:${f.nodeId}`));
    const byHash = new Map<string, MockDuplicateCandidate[]>();
    for (const candidate of state.queue) {
      if (failed.has(`${candidate.scanId}:${candidate.nodeId}`)) continue;
      const key = pseudoHash(candidate);
      const bucket = byHash.get(key);
      if (bucket) bucket.push(candidate);
      else byHash.set(key, [candidate]);
    }
    let groupId = 0;
    for (const [contentHash, members] of byHash) {
      const first = members[0];
      if (members.length < 2 || !first) continue;
      groupId += 1;
      const size = first.size;
      state.groups.push({
        groupId,
        contentHash,
        size,
        memberCount: members.length,
        totalBytes: size * members.length,
        redundantBytes: size * (members.length - 1),
        verified: state.config.verifyBytes,
      });
      for (const member of members) {
        state.files.push({
          groupId,
          scanId: member.scanId,
          nodeId: member.nodeId,
          displayPath: member.displayPath,
          size: member.size,
          modifiedAt: member.modifiedAt,
          ownerSid: member.ownerSid,
        });
      }
    }
    state.groups.sort((a, b) => b.redundantBytes - a.redundantBytes || a.groupId - b.groupId);
    state.run.groupCount = state.groups.length;
    state.run.duplicateFiles = state.groups.reduce((a, g) => a + g.memberCount, 0);
    state.run.redundantBytes = state.groups.reduce((a, g) => a + g.redundantBytes, 0);
  }

  private finish(runId: string, state: DuplicateRun["state"]): void {
    const entry = this.require(runId);
    entry.run.state = state;
    entry.run.phase = null;
    entry.run.completedAt = this.now().getTime();
    this.emit("state", runId);
  }

  private emit(kind: DuplicateEvent["kind"], runId: string): void {
    const summary = { ...this.require(runId).run };
    for (const listener of this.listeners) listener({ kind, runId, summary });
  }
}
