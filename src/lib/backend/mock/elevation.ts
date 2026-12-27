import type {
  AppError,
  ElevationCapabilities,
  ElevationDeniedPath,
  ElevationTask,
} from "@/lib/tauri";

/** What the mock needs from the scan side to answer "what was denied here?". */
export interface MockElevationSource {
  /** Scan errors that a re-read with administrator rights could plausibly fix. */
  deniedPaths(scanId: string, limit: number): ElevationDeniedPath[];
  hasScan(scanId: string): boolean;
  /**
   * Whether the scan has not reached a terminal state yet. Mirrors
   * `ScanState::is_terminal` (Rust) via `isActiveScan` — an elevated graft
   * attaches to a scan's *final* rows, so one still running is refused before
   * the (simulated) UAC prompt, exactly as `SqliteElevationIndex::open`
   * revalidates the same rule again when it actually opens the database.
   */
  isScanRunning(scanId: string): boolean;
}

export interface MockElevationOptions {
  /** Simulate a platform that has no elevation path at all (macOS, Linux). */
  supported?: boolean;
  /**
   * How the simulated Windows prompt — and the session that follows it — is
   * answered. `helperMismatch` models a helper that does not match this
   * build (issue #27 acceptance criterion 4): the task reaches `failed`
   * carrying `ELEVATION_HELPER_MISMATCH`, exercisable on a Mac even though a
   * real mismatch only happens on Windows. `rootNotInScan` models the graft
   * finding no row for the root once it opens the scan database — the task
   * reaches `failed` carrying `ELEVATION_ROOT_NOT_IN_SCAN`
   * (elevation::index::root_not_in_scan).
   */
  outcome?: "accepted" | "declined" | "helperMismatch" | "rootNotInScan";
  /** Whether the simulated helper is code-signed. False everywhere today (ADR-015 decision 5). */
  signed?: boolean;
}

/** Entries the simulated helper reports per tick while it walks the root. */
const ENTRIES_PER_TICK = 400;
/** Ticks a simulated elevated read takes before it completes. */
const TICKS_TO_COMPLETE = 3;

// Verbatim copy of the AppError elevation::graft::map_client_error and
// failure_for_exit_code both produce for a protocol mismatch, on either
// route (a real ErrorFrame or a helper that exits before its pipe exists).
const HELPER_MISMATCH_FAILURE: AppError = {
  code: "ELEVATION_HELPER_MISMATCH",
  category: "internal",
  message: "The privileged helper does not match this build.",
  retryable: false,
};

// Verbatim copy of the AppError elevation::index::root_not_in_scan produces
// when ElevationIndex::open finds no row for the root in this scan.
const ROOT_NOT_IN_SCAN_FAILURE: AppError = {
  code: "ELEVATION_ROOT_NOT_IN_SCAN",
  category: "validation",
  message: "This folder is not part of the scan the elevation was requested for.",
  retryable: false,
};

// Verbatim copy of NON_WINDOWS_REASON in src-tauri/src/elevation/capability.rs.
const NON_WINDOWS_REASON =
  "Elevation is a Windows mechanism (UAC + a privileged helper). This platform has no " +
  "supported equivalent, so OmniSpace refuses rather than approximating one.";

const MOCK_HELPER_PATH = "C:\\Users\\me\\AppData\\Local\\OmniSpace\\omnispace-helper.exe";

/**
 * In-memory stand-in for the Rust elevation service. It models the *shape* of
 * the flow — capability check, denied-path list, one prompt per root, a task
 * that runs and finishes — so the UI can be built and tested on a Mac.
 *
 * It never claims to have really elevated anything. No process is launched, no
 * pipe is opened, and no path is re-read: `entriesSeen` counts numbers this
 * file made up. A green "Elevated scan complete" here proves the UI reacted to
 * the state machine, and nothing whatsoever about Windows.
 */
export class MockElevationEngine {
  private readonly tasks = new Map<string, ElevationTask>();
  private readonly listeners = new Set<(task: ElevationTask) => void>();
  /** Ticks each running task has left before it completes. */
  private readonly remaining = new Map<string, number>();
  private counter = 0;

  constructor(
    private readonly source: MockElevationSource,
    private readonly now: () => Date,
    private readonly options: MockElevationOptions = {},
  ) {}

  private get supported(): boolean {
    return this.options.supported ?? true;
  }

  capabilities(): ElevationCapabilities {
    if (!this.supported) {
      return {
        supported: false,
        reason: NON_WINDOWS_REASON,
        signed: false,
        writeVerbsEnabled: false,
        helperPath: null,
      };
    }
    return {
      supported: true,
      reason: null,
      // Both false on purpose: the write verbs are compiled out of an unsigned
      // build, so the mock must not let the UI be developed against a build
      // that has them (ADR-015 decision 5).
      signed: this.options.signed ?? false,
      writeVerbsEnabled: false,
      helperPath: MOCK_HELPER_PATH,
    };
  }

  deniedPaths(scanId: string, limit: number): ElevationDeniedPath[] {
    // The Rust command opens the scan's own database to answer this, so an
    // unknown scan surfaces the query service's SCAN_DB_NOT_FOUND, not an
    // elevation-specific code.
    if (!this.source.hasScan(scanId)) throw new Error("SCAN_DB_NOT_FOUND");
    return this.source.deniedPaths(scanId, Math.max(0, limit));
  }

  /**
   * Answers the simulated prompt before resolving, because the real launch
   * blocks until the user decides. A declined prompt returns a task in state
   * `declined` — it does not throw.
   */
  start(scanId: string, root: string): ElevationTask {
    // Order mirrors commands::elevation::start in the Rust backend: scan
    // lookup, then scan-finished, then capability, then root, then the
    // active-task ceiling.
    if (!this.source.hasScan(scanId)) throw new Error("ELEVATION_SCAN_NOT_FOUND");
    if (this.source.isScanRunning(scanId)) throw new Error("ELEVATION_SCAN_NOT_FINISHED");
    if (!this.supported) throw new Error("ELEVATION_UNAVAILABLE");
    if (root.trim().length === 0) throw new Error("ELEVATION_ROOT_REQUIRED");
    if (this.activeTask()) throw new Error("ELEVATION_TASK_ACTIVE");

    this.counter += 1;
    const startedAt = this.now().getTime();
    const task: ElevationTask = {
      taskId: `elev-${startedAt.toString(36)}-${this.counter}`,
      scanId,
      root,
      state: "requesting",
      startedAt,
      completedAt: null,
      entriesSeen: 0,
      failure: null,
    };
    this.tasks.set(task.taskId, task);
    this.emit(task);

    const declined = (this.options.outcome ?? "accepted") === "declined";
    const answered: ElevationTask = declined
      ? { ...task, state: "declined", completedAt: startedAt }
      : { ...task, state: "running" };
    this.tasks.set(task.taskId, answered);
    if (!declined) this.remaining.set(task.taskId, TICKS_TO_COMPLETE);
    this.emit(answered);
    return { ...answered };
  }

  cancel(taskId: string): ElevationTask {
    const task = this.tasks.get(taskId);
    if (!task) throw new Error("ELEVATION_TASK_NOT_FOUND");
    // A task that has already finished is left exactly as it is: no event,
    // no state flip, and no error. Cancelling is a no-op past that point,
    // not a retroactive edit of how the task ended.
    if (task.state !== "requesting" && task.state !== "running") {
      return { ...task };
    }
    // Mirrors ElevationService::cancel: the prompt on the secure desktop can
    // only be answered by the user.
    if (task.state === "requesting") throw new Error("ELEVATION_PROMPT_NOT_CANCELLABLE");
    const cancelled: ElevationTask = {
      ...task,
      state: "cancelled",
      completedAt: this.now().getTime(),
    };
    this.tasks.set(taskId, cancelled);
    this.remaining.delete(taskId);
    this.emit(cancelled);
    return { ...cancelled };
  }

  tick(): void {
    for (const [taskId, left] of [...this.remaining]) {
      const task = this.tasks.get(taskId);
      if (!task) {
        this.remaining.delete(taskId);
        continue;
      }
      const entriesSeen = task.entriesSeen + ENTRIES_PER_TICK;
      if (left <= 1) {
        // Either failure mode still enumerates whatever it enumerated before
        // the session ended — entriesSeen is not reset to zero, exactly as
        // `ElevationTask::record_entries` preserves it ahead of `failed` in
        // the Rust service.
        const failure =
          this.options.outcome === "helperMismatch"
            ? HELPER_MISMATCH_FAILURE
            : this.options.outcome === "rootNotInScan"
              ? ROOT_NOT_IN_SCAN_FAILURE
              : null;
        const done: ElevationTask = {
          ...task,
          state: failure ? "failed" : "completed",
          entriesSeen,
          completedAt: this.now().getTime(),
          failure: failure ? { ...failure } : null,
        };
        this.remaining.delete(taskId);
        this.tasks.set(taskId, done);
        this.emit(done);
        continue;
      }
      const next: ElevationTask = { ...task, entriesSeen };
      this.remaining.set(taskId, left - 1);
      this.tasks.set(taskId, next);
      this.emit(next);
    }
  }

  hasActiveTasks(): boolean {
    return this.remaining.size > 0;
  }

  onEvent(listener: (task: ElevationTask) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  dispose(): void {
    this.listeners.clear();
    this.remaining.clear();
  }

  private activeTask(): ElevationTask | undefined {
    for (const task of this.tasks.values()) {
      if (task.state === "requesting" || task.state === "running") return task;
    }
    return undefined;
  }

  private emit(task: ElevationTask): void {
    const payload = { ...task };
    this.listeners.forEach((listener) => listener(payload));
  }
}
