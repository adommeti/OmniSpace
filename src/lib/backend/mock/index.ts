import type {
  AiEvent,
  AppError,
  AppSettings,
  ChipView,
  ToolChip,
  DestinationPickKind,
  DuplicateRunConfig,
  ExportDiagnosticsRequest,
  ExportReportRequest,
  ExportScanRequest,
  FileDropEvent,
  LocationAccess,
  LocationValidation,
  OperationItemRef,
  SavedLocation,
  SavedLocationPatch,
  SaveLocationRequest,
  OperationPlan,
  PageRequest,
  QuarantineRootEntry,
  ShareQuarantine,
  StartDuplicateRunRequest,
  StartScansRequest,
  StartScansResponse,
  TargetKind,
  ValidateLocationRequest,
} from "@/lib/tauri";
import {
  AppErrorException,
  DEFAULT_APP_SETTINGS,
  isActiveScan,
  MAX_DENIED_PATHS,
  MAX_DUPLICATE_SCOPES,
  PERFORMANCE_LIMITS,
} from "@/lib/tauri";
import type { ParsedPath } from "@/lib/validation/paths";
import { parseWindowsPath, shareOf, validateExclusion } from "@/lib/validation/paths";

import type { OmniSpaceBackend } from "../types";
import { MockAiEngine } from "./ai";
import { MockDuplicateEngine } from "./duplicates";
import { MockElevationEngine } from "./elevation";
import { MockImportExportEngine } from "./importExport";
import { MockOperationEngine } from "./operations";
import { MockScanEngine, type MockResourceConfig } from "./engine";
import { MockQueryEngine } from "./query";
import { MOCK_VOLUMES, createSeedLocations, createSeedScans } from "./seed";
import { type KeyValueStorage, defaultStorage, readJson, writeJson } from "./storage";

export interface MockBackendOptions {
  /** Interval between simulated scan steps; `null` disables timers (tests call `tick()`). */
  tickMs?: number | null;
  /** Artificial IPC latency for realistic loading states. */
  latencyMs?: number;
  now?: () => Date;
  storage?: KeyValueStorage;
  /** Start with the demo scans/locations. */
  seed?: boolean;
  /** Simulate a machine with no OS credential store (AI key cannot be saved). */
  secretStorageAvailable?: boolean;
  /** Simulate a platform with no elevation path, so the affordance must refuse. */
  elevationSupported?: boolean;
  /**
   * How the simulated Windows prompt — and the session that follows it — is
   * answered. `"declined"` is a normal outcome; `"helperMismatch"` models a
   * helper that does not match this build (issue #27 acceptance criterion 4);
   * `"rootNotInScan"` models the graft finding no row for the root once it
   * opens the scan database.
   */
  elevationOutcome?: "accepted" | "declined" | "helperMismatch" | "rootNotInScan";
  /** Simulate a code-signed helper. Defaults to false, matching every real build today. */
  elevationSigned?: boolean;
  /**
   * Scripts the native destination picker, which has no browser equivalent.
   * Default: every pick is dismissed (`null`).
   */
  pickDestination?: (kind: DestinationPickKind, startIn: string | null) => string | null;
}

export interface MockBackend extends OmniSpaceBackend {
  readonly kind: "mock";
  /** The simulated AI provider (tests script failures through it). */
  readonly ai: MockAiEngine;
  /**
   * Advance every active scan and duplicate analysis by `steps` simulated
   * ticks (tests/dev tooling).
   */
  tick(steps?: number): void;
  /** Pretend the target of `scanId` went offline mid-scan (tests/dev tooling). */
  simulateDisconnect(scanId: string): void;
  /** Pretend the user dropped these paths on the window (tests/dev tooling). */
  simulateFileDrop(paths: string[]): void;
  /** Stop timers; safe to call repeatedly. */
  dispose(): void;
}

const SETTINGS_KEY = "omnispace.mock.settings.v1";
const LOCATIONS_KEY = "omnispace.mock.saved-locations.v1";

function validationError(code: string, message: string, path?: string): AppError {
  return { code, category: "validation", message, retryable: false, path };
}

/** Rust renders the kind with `{:?}` in LOCATION_KIND_MISMATCH; mirror the Debug names. */
const RUST_KIND_NAMES: Record<TargetKind, string> = {
  localVolume: "LocalVolume",
  localFolder: "LocalFolder",
  uncPath: "UncPath",
  mappedDrive: "MappedDrive",
};

/** `check_target_kind` in saved.rs: kind must match the parsed shape, except `mappedDrive` for any drive path. */
function checkTargetKind(parsed: ParsedPath, requested: TargetKind): void {
  const consistent =
    requested === parsed.targetKind ||
    (requested === "mappedDrive" && parsed.driveLetter !== undefined);
  if (consistent) return;
  throw new AppErrorException(
    validationError(
      "LOCATION_KIND_MISMATCH",
      `'${parsed.displayPath}' does not match the requested location kind (${RUST_KIND_NAMES[requested]}); it looks like ${RUST_KIND_NAMES[parsed.targetKind]}.`,
      parsed.displayPath,
    ),
  );
}

/** `validate_exclusions` in saved.rs: reject the whole call on the first bad pattern, store trimmed. */
function validateExclusions(patterns: string[]): string[] {
  return patterns.map((pattern) => {
    const message = validateExclusion(pattern);
    if (message !== null)
      throw new AppErrorException(validationError("INVALID_EXCLUSION", message));
    return pattern.trim();
  });
}

/** Duplicate-run refusals carry the same codes as the Rust engine. */
function duplicateError(error: unknown): AppError {
  // An error surfaced from the query engine (unknown scan/node) already
  // carries its own code and message; pass it through unchanged rather than
  // reporting it under the generic fallback below.
  if (error instanceof AppErrorException) return error.error;
  const code = error instanceof Error ? error.message : "DUPLICATE_RUN_NOT_FOUND";
  const messages: Record<string, string> = {
    DUPLICATE_RUN_NOT_FOUND: "That duplicate analysis does not exist.",
    DUPLICATE_RUN_IN_PROGRESS:
      "A duplicate analysis is already running; cancel it before starting another.",
    DUPLICATE_RUN_ACTIVE: "Cancel the analysis before deleting it.",
    DUPLICATE_GROUP_NOT_FOUND: "No such duplicate group in this run.",
    NO_DUPLICATE_SCOPES: "Select at least one scan or folder to analyse.",
    OVERLAPPING_DUPLICATE_SCOPES:
      "Two selected scopes overlap; a folder cannot be analysed together with the scan or folder that contains it",
    TOO_MANY_DUPLICATE_SCOPES: `At most ${MAX_DUPLICATE_SCOPES} scopes per run`,
    DUPLICATE_SCOPE_REPEATED: "The same scope was selected twice",
    INVALID_SCAN_ID: "Scan id must be 1-64 ASCII alphanumeric, '-' or '_' characters",
  };
  return {
    code,
    category: "validation",
    message: messages[code] ?? "The duplicate analysis could not be updated.",
    retryable: false,
  };
}

/**
 * Operation refusals carry the same codes as the Rust service; a plan
 * refusal arrives with its Rust wording already attached.
 */
function operationError(error: unknown): AppError {
  if (error instanceof AppErrorException) return error.error;
  const code = error instanceof Error ? error.message : "OPERATION_NOT_FOUND";
  const messages: Record<string, string> = {
    OPERATION_NOT_FOUND: "That operation is not in the journal.",
    OPERATION_NOT_PREVIEWED: "Preview the operation again before running it.",
    OPERATION_ALREADY_RUNNING: "Wait for the running file operation to finish.",
    OPERATION_NOT_RUNNING: "That operation is not running.",
    OPERATION_RUNNING: "Cancel the operation before removing its journal entry.",
    NO_OPERATION_ITEMS: "Select at least one item",
    TOO_MANY_OPERATION_ITEMS: "At most 10000 items in one operation",
    TOO_MANY_OPERATION_GROUPS: "At most 10000 duplicate group members in one operation",
    OPERATION_ITEM_REPEATED: "The same item appears twice in one operation",
    RENAME_NEEDS_ONE_ITEM: "Rename applies to a single item",
    INVALID_NAME: "Enter a name",
    NO_DESTINATION: "Choose a destination",
    INVALID_DESTINATION: "The destination must be a full path",
    NODE_NOT_FOUND: "Those items are not in this scan any more.",
    INVALID_DUPLICATE_RUN_ID: "Run id must be 1-64 ASCII alphanumeric, '-' or '_' characters",
    DUPLICATE_RUN_NOT_FOUND: "No such duplicate run",
    DUPLICATE_GROUP_NOT_FOUND: "No such duplicate group in this run",
  };
  return {
    code,
    category: "validation",
    message: messages[code] ?? "The file operation could not be started.",
    retryable: false,
  };
}

/** Elevation refusals carry the same codes, categories and messages as the Rust elevation service. */
function elevationError(error: unknown): AppError {
  const code = error instanceof Error ? error.message : "ELEVATION_UNAVAILABLE";
  const refusals: Record<string, Pick<AppError, "category" | "message">> = {
    ELEVATION_UNAVAILABLE: {
      category: "internal",
      message: "Elevated tasks are not available in this build.",
    },
    ELEVATION_SCAN_NOT_FOUND: { category: "validation", message: "That scan does not exist." },
    // Checked before the (simulated) UAC prompt, mirroring
    // commands::elevation::start — a graft attaches to a scan's final rows.
    ELEVATION_SCAN_NOT_FINISHED: {
      category: "validation",
      message: "This scan has not finished yet.",
    },
    ELEVATION_ROOT_REQUIRED: {
      category: "validation",
      message: "An elevated task needs the folder it is for.",
    },
    ELEVATION_TASK_ACTIVE: {
      category: "validation",
      message: "Another elevated task is already waiting for consent.",
    },
    ELEVATION_TASK_NOT_FOUND: { category: "validation", message: "No such elevated task." },
    ELEVATION_PROMPT_NOT_CANCELLABLE: {
      category: "validation",
      message: "The Windows consent prompt can only be answered by the user.",
    },
    // Reached by both a real protocol-mismatch reply and a helper that exits
    // before its pipe exists (elevation::graft::ELEVATION_HELPER_MISMATCH) —
    // the mock's `helperMismatch` outcome models the latter.
    ELEVATION_HELPER_MISMATCH: {
      category: "internal",
      message: "The privileged helper does not match this build.",
    },
    // The graft's own root, resolved once it opens the scan database — not
    // the unelevated scan lookup ELEVATION_SCAN_NOT_FOUND already covers.
    // Reached after the (simulated) UAC prompt, mirroring
    // elevation::index::root_not_in_scan; the mock's `rootNotInScan` outcome
    // models it.
    ELEVATION_ROOT_NOT_IN_SCAN: {
      category: "validation",
      message: "This folder is not part of the scan the elevation was requested for.",
    },
    SCAN_DB_NOT_FOUND: { category: "database", message: "The scan database does not exist" },
  };
  const refusal = refusals[code] ?? {
    category: "internal" as const,
    message: "The elevated scan could not be started.",
  };
  return { code, ...refusal, retryable: false };
}

/** Import/export refusals carry the same codes as the Rust service. */
function importExportError(error: unknown): AppError {
  const code = error instanceof Error ? error.message : "SCAN_NOT_FOUND";
  const messages: Record<string, string> = {
    SCAN_NOT_FOUND: "No scan with this id is catalogued",
    IMPORT_SOURCE_NOT_FOUND: "That file could not be found",
    IMPORT_SOURCE_WRONG_EXTENSION: "OmniSpace only imports .omniscan files",
    IMPORT_CHECKSUM_MISMATCH:
      "This package failed checksum verification and may be corrupt or tampered with",
  };
  const category = code.startsWith("IMPORT_") ? ("import" as const) : ("validation" as const);
  return {
    code,
    category,
    message: messages[code] ?? "That import/export request could not be completed.",
    retryable: false,
  };
}

/** Engine lifecycle refusals carry the same codes as the Rust orchestrator. */
function lifecycleError(error: unknown): AppError {
  const code = error instanceof Error ? error.message : "SCAN_NOT_FOUND";
  const messages: Record<string, string> = {
    SCAN_NOT_FOUND: "That scan does not exist.",
    SCAN_NOT_PAUSABLE: "This scan can no longer be paused; it has finished enumerating.",
    SCAN_NOT_PAUSED: "That scan is not paused.",
  };
  return {
    code,
    category: "operation",
    message: messages[code] ?? "That scan cannot be changed.",
    retryable: false,
  };
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null;
}

function isSettings(v: unknown): v is AppSettings {
  return isRecord(v) && v.version === 1 && isRecord(v.scanDefaults) && isRecord(v.performance);
}

function isLocationList(v: unknown): v is SavedLocation[] {
  return Array.isArray(v) && v.every((l) => isRecord(l) && typeof l.locationId === "string");
}

/** UNC (with a share), drive-rooted or POSIX-absolute. Mirrors `settings::is_full_path`. */
function isFullPath(value: string): boolean {
  const t = value.trim();
  return shareOf(t) !== null || /^[A-Za-z]:[\\/]/.test(t) || t.startsWith("/");
}

function fullPathOrNull(value: string | null | undefined): string | null {
  return typeof value === "string" && isFullPath(value) ? value.trim() : null;
}

/** Same rules as `SmbQuarantineSettings::validated`: normalise, drop, last wins. */
function normaliseShares(input: Partial<ShareQuarantine>[] | undefined): ShareQuarantine[] {
  const out: ShareQuarantine[] = [];
  for (const entry of input ?? []) {
    const share = shareOf(String(entry.share ?? "").trim());
    const root = String(entry.root ?? "").trim();
    if (!share || !isFullPath(root) || shareOf(root) !== share) continue;
    const existing = out.find((s) => s.share === share);
    if (existing) existing.root = root;
    else out.push({ share, root });
  }
  return out;
}

function clampSettings(input: AppSettings): AppSettings {
  const performance = { ...DEFAULT_APP_SETTINGS.performance };
  for (const key of Object.keys(PERFORMANCE_LIMITS) as (keyof typeof PERFORMANCE_LIMITS)[]) {
    const { min, max } = PERFORMANCE_LIMITS[key];
    const raw = Number(input.performance[key]);
    performance[key] = Number.isFinite(raw) ? Math.min(max, Math.max(min, Math.round(raw))) : min;
  }
  // Rows written before these fields existed have no `operations`/`smbQuarantine`.
  const operations: Partial<AppSettings["operations"]> = input.operations ?? {};
  return {
    version: 1,
    scanDefaults: {
      ...DEFAULT_APP_SETTINGS.scanDefaults,
      ...input.scanDefaults,
      exclusions: [...(input.scanDefaults.exclusions ?? [])],
    },
    performance,
    operations: {
      collisionPolicy: operations.collisionPolicy === "keepBoth" ? "keepBoth" : "skip",
      archiveFolder: fullPathOrNull(operations.archiveFolder),
      copyMoveDestination: fullPathOrNull(operations.copyMoveDestination),
    },
    smbQuarantine: { shares: normaliseShares(input.smbQuarantine?.shares) },
  };
}

/** Access rules for the mock network: deterministic by host/share name. */
function probeNetwork(server: string, share: string): { access: LocationAccess; error?: AppError } {
  const host = server.toLowerCase();
  const path = `\\\\${server}\\${share}`;
  if (host === "nas-old" || host.startsWith("offline") || host.endsWith(".invalid")) {
    return {
      access: "unavailable",
      error: {
        code: "TARGET_UNREACHABLE",
        category: "network",
        message: "The network path was not found.",
        details: "The server did not respond to an SMB connection using your current identity.",
        retryable: true,
        path,
        osCode: 53,
      },
    };
  }
  if (share.toLowerCase().includes("denied") || (host.startsWith("fs02") && share.endsWith("$"))) {
    return {
      access: "denied",
      error: {
        code: "ACCESS_DENIED",
        category: "permission",
        message: "Access is denied for your current Windows identity.",
        details:
          "OmniSpace never stores network credentials; connect to the share in Windows first.",
        retryable: true,
        path,
        osCode: 5,
      },
    };
  }
  return { access: "available" };
}

export function createMockBackend(options: MockBackendOptions = {}): MockBackend {
  const now = options.now ?? (() => new Date());
  const tickMs = options.tickMs === undefined ? 600 : options.tickMs;
  const latencyMs = options.latencyMs ?? 120;
  const storage = options.storage ?? defaultStorage();
  const seed = options.seed ?? true;

  let settings: AppSettings = clampSettings(
    readJson(storage, SETTINGS_KEY, isSettings) ?? DEFAULT_APP_SETTINGS,
  );
  let locations: SavedLocation[] =
    readJson(storage, LOCATIONS_KEY, isLocationList) ?? (seed ? createSeedLocations() : []);

  // The mock mirrors the Rust governor closely enough to drive the dashboard:
  // concurrency and worker budgets come from the same settings the backend
  // stores, and the network budget is a fraction of the metadata one.
  const resources = (): MockResourceConfig => ({
    maxConcurrentScans: settings.performance.globalScanConcurrency,
    metadataWorkers: Math.max(
      settings.performance.globalScanConcurrency,
      settings.performance.metadataWorkers,
    ),
    ownerWorkers: settings.performance.ownerWorkers,
    networkWorkers: Math.max(1, Math.floor(settings.performance.metadataWorkers / 2)),
    maxWorkersPerScan: Math.max(1, Math.ceil(settings.performance.metadataWorkers / 2)),
    maxWorkersPerNetworkScan: 2,
    batchSize: 2_000,
    queueCapacityBatches: 8,
  });

  const engine = new MockScanEngine(now, resources, seed ? createSeedScans(now()) : []);

  const query = new MockQueryEngine({ getScan: (id) => engine.get(id) }, now);

  const duplicates = new MockDuplicateEngine(
    {
      candidates: (scanId, nodeId, minSizeBytes) =>
        query.duplicateCandidates(scanId, nodeId, minSizeBytes).map((c) => ({ ...c, scanId })),
      ancestorIds: (scanId, nodeId) => query.nodeAncestry(scanId, nodeId).map((e) => e.node.nodeId),
    },
    now,
  );

  const operations = new MockOperationEngine(
    {
      nodesByIds: (scanId, nodeIds) => query.nodesByIds(scanId, nodeIds),
      markScansStale: (scanIds, at) => {
        engine.markStale(scanIds, at);
        for (const scanId of scanIds) query.invalidate(scanId);
      },
      // Mirrors `recycle::platform_drive_kind` via a mapped drive's scan, the
      // only drive kind this mock's seed data distinguishes; everything else
      // reads as fixed (issue #86).
      driveKind: (letter) =>
        engine
          .list()
          .some(
            (s) =>
              s.targetKind === "mappedDrive" &&
              s.displayPath.toUpperCase().startsWith(`${letter}:`),
          )
          ? "mapped"
          : "fixed",
      groupMemberCount: (runId, groupId) => duplicates.groupMemberCount(runId, groupId),
    },
    now,
  );

  const pickDestinationScript = options.pickDestination ?? (() => null);

  /** Mirrors `commands::operations::resolve_roots`: group by share or suggested local root. */
  function resolveQuarantineRoots(items: OperationItemRef[]): QuarantineRootEntry[] {
    const out: { key: string; entry: QuarantineRootEntry }[] = [];
    for (const item of items) {
      const [node] = query.nodesByIds(item.scanId, [item.nodeId]);
      if (!node) throw new Error("NODE_NOT_FOUND");
      const share = shareOf(node.displayPath);
      const drive = node.displayPath.match(/^[A-Za-z]:/)?.[0].toUpperCase();
      const base = share ?? drive ?? node.displayPath.replace(/\\+$/, "");
      const suggestion = `${base}\\.omnispace-quarantine`;
      const key = share ?? suggestion;
      const existing = out.find((e) => e.key === key);
      if (existing) {
        existing.entry.items.push(item);
        continue;
      }
      const configured = share
        ? settings.smbQuarantine.shares.find((s) => s.share === share)?.root
        : undefined;
      out.push({
        key,
        entry: {
          share,
          root: configured ?? suggestion,
          suggested: configured === undefined,
          items: [item],
        },
      });
    }
    return out.map((e) => e.entry);
  }

  // Denied paths come straight out of the scan's error table, exactly as the
  // Rust side reads them: elevation is only ever offered for something the
  // unelevated scan already recorded as unreadable.
  const elevation = new MockElevationEngine(
    {
      hasScan: (scanId) => engine.get(scanId) !== undefined,
      // Mirrors ScanState::is_terminal via the same active-state set the
      // scans list already uses: a scan not in it has nothing left to write,
      // which is the property an elevated graft actually depends on.
      isScanRunning: (scanId) => {
        const scan = engine.get(scanId);
        return scan !== undefined && isActiveScan(scan);
      },
      deniedPaths: (scanId, limit) =>
        query
          .scanErrors(scanId, { offset: 0, limit: MAX_DENIED_PATHS })
          .items.filter((e) => e.osCode === 5)
          .slice(0, limit)
          .map((e) => ({ path: e.path, osCode: e.osCode ?? null, message: e.message })),
    },
    now,
    {
      supported: options.elevationSupported,
      outcome: options.elevationOutcome,
      signed: options.elevationSigned,
    },
  );

  // Provider configuration lives only in this engine: nothing about the AI key
  // is written through `storage`, which is the mock's `localStorage`.
  const ai = new MockAiEngine({ secretStorageAvailable: options.secretStorageAvailable });

  // The read-only tool surface the mock analyst can reach. Note what is not
  // here: nothing from the operation engine. The mock enforces the same
  // boundary as the Rust registry, so a frontend test cannot accidentally
  // prove the AI can mutate something (ADR-014).
  const aiListeners = new Set<(event: AiEvent) => void>();
  const emitAiEvent = (event: AiEvent) => {
    aiListeners.forEach((listener) => listener(event));
  };
  ai.setToolRunner((tool, args) => {
    const scanId = String(args.scanId ?? "");
    const scan = engine.get(scanId);
    const scopePath = typeof args.scopePath === "string" ? args.scopePath : undefined;
    const chipFor = (view: ChipView, label: string, params: [string, string][] = []): ToolChip => ({
      label,
      scanId,
      view,
      params,
    });
    switch (tool) {
      case "owner_breakdown":
        return {
          result: query.ownerBreakdown(scanId, {
            scope: null,
            staleAfterDays: 365,
            now: now().getTime(),
            limit: 20,
          }),
          chip: chipFor("owners", "Owner analysis · 365d", [["stale", "365"]]),
        };
      case "age_breakdown":
        return {
          result: query.ageBreakdown(scanId, {
            scope: null,
            thresholdsDays: [],
            now: now().getTime(),
          }),
          chip: chipFor("age", "Age analysis · 730d", [["olderThan", "730"]]),
        };
      case "extension_breakdown":
        return {
          result: query.extensionBreakdown(scanId, null, 20),
          chip: chipFor("extensions", "Extension breakdown"),
        };
      case "largest_files":
        return {
          result: query.largestFiles(scanId, null, 20),
          chip: chipFor("files", "Largest files · top 20", [
            ["sort", "logicalSize"],
            ["dir", "desc"],
          ]),
        };
      case "scan_error_summary":
        return {
          result: query.scanErrors(scanId, { offset: 0, limit: 20 }),
          chip: chipFor("errors", "Scan errors"),
        };
      case "duplicate_summary": {
        const runs = duplicates.list();
        return {
          result: runs.length
            ? { available: true, runs, totalRuns: runs.length }
            : {
                available: false,
                reason:
                  "Duplicate detection has not been run. It is a separate operation the user " +
                  "starts explicitly, so nothing is known about duplicates yet.",
                runs: [],
              },
        };
      }
      default:
        return {
          result: {
            scan: {
              rootPath: scan?.displayPath ?? null,
              state: scan?.state ?? null,
              startedAt: scan?.startedAt ?? null,
            },
            scopePath: scopePath ?? scan?.displayPath ?? null,
            ...query.scopeSummary(scanId, null),
          },
          chip: chipFor("overview", `Overview · ${scan?.displayName ?? "scan"}`),
        };
    }
  });

  const importExport = new MockImportExportEngine(
    {
      getScan: (scanId) => engine.get(scanId),
      installImportedScan: (summary) => engine.installImported(summary),
    },
    now,
  );

  /** Stands in for the native `tauri://drag-*` channel (tests/dev tooling). */
  const dropListeners = new Set<(event: FileDropEvent) => void>();

  let timer: ReturnType<typeof setInterval> | undefined;
  let counter = 0;

  const persistLocations = () => writeJson(storage, LOCATIONS_KEY, locations);

  const delay = <T>(value: T): Promise<T> =>
    latencyMs > 0
      ? new Promise((resolve) => setTimeout(() => resolve(value), latencyMs))
      : Promise.resolve(value);

  /** Query calls: synchronous engine work behind the same simulated latency; errors reject. */
  const run = <T>(fn: () => T): Promise<T> => {
    try {
      return delay(fn());
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  };

  /** Duplicate calls: engine refusals become typed `AppError`s, like Rust. */
  const runDuplicate = <T>(fn: () => T): Promise<T> => {
    try {
      return delay(fn());
    } catch (error) {
      return Promise.reject(new AppErrorException(duplicateError(error)));
    }
  };

  /** Operation calls: same treatment, with the operation error codes. */
  const runOperation = <T>(fn: () => T): Promise<T> => {
    try {
      return delay(fn());
    } catch (error) {
      return Promise.reject(new AppErrorException(operationError(error)));
    }
  };

  /** Elevation calls: same treatment, with the elevation error codes. */
  const runElevation = <T>(fn: () => T): Promise<T> => {
    try {
      return delay(fn());
    } catch (error) {
      return Promise.reject(new AppErrorException(elevationError(error)));
    }
  };

  /** Import/export calls: same treatment, with the import/export error codes. */
  const runImportExport = <T>(fn: () => T): Promise<T> => {
    try {
      return delay(fn());
    } catch (error) {
      return Promise.reject(new AppErrorException(importExportError(error)));
    }
  };

  const ensureTimer = () => {
    if (tickMs === null || tickMs <= 0 || timer !== undefined) return;
    timer = setInterval(() => {
      engine.tick();
      duplicates.tick();
      operations.tick();
      elevation.tick();
      if (
        !engine.hasActiveScans() &&
        !duplicates.hasActiveRuns() &&
        !operations.hasActiveOperations() &&
        !elevation.hasActiveTasks() &&
        timer !== undefined
      ) {
        clearInterval(timer);
        timer = undefined;
      }
    }, tickMs);
  };

  // Keep saved-location freshness in step with scan completion.
  engine.onEvent((event) => {
    if (event.kind !== "state") return;
    const done = event.scan.state === "completed" || event.scan.state === "completedWithErrors";
    if (!done) return;
    const idx = locations.findIndex(
      (l) => l.displayPath.toLowerCase() === event.scan.displayPath.toLowerCase(),
    );
    const existing = locations[idx];
    if (existing) {
      locations[idx] = { ...existing, lastScannedAt: event.scan.completedAt, access: "available" };
      persistLocations();
    }
  });

  ensureTimer();

  function classify(displayPath: string, syntaxKind: TargetKind): TargetKind {
    if (syntaxKind !== "localVolume") return syntaxKind;
    const volume = MOCK_VOLUMES.find((v) => v.rootPath === displayPath);
    return volume?.kind === "mapped" ? "mappedDrive" : "localVolume";
  }

  function validate(path: string): LocationValidation {
    const parsed = parseWindowsPath(path);
    if (!parsed.ok) {
      throw new AppErrorException(validationError(`PATH_${parsed.code}`, parsed.message, path));
    }
    const { value } = parsed;
    const checkedAt = now().toISOString();
    if (value.targetKind === "uncPath") {
      const probe = probeNetwork(value.server ?? "", value.share ?? "");
      return {
        displayPath: value.displayPath,
        targetKind: "uncPath",
        access: probe.access,
        filesystem: probe.access === "available" ? "NTFS (SMB)" : undefined,
        capacityBytes: probe.access === "available" ? 40_000_000_000_000 : null,
        freeBytes: probe.access === "available" ? 6_200_000_000_000 : null,
        checkedAt,
        warnings: value.warnings,
        error: probe.error,
      };
    }
    const volume = MOCK_VOLUMES.find((v) => v.driveLetter === value.driveLetter);
    const targetKind = classify(`${value.driveLetter}:\\`, "localVolume");
    if (!volume) {
      return {
        displayPath: value.displayPath,
        targetKind: value.targetKind,
        access: "unavailable",
        capacityBytes: null,
        freeBytes: null,
        checkedAt,
        warnings: [],
        error: {
          code: "DRIVE_NOT_FOUND",
          category: "filesystem",
          message: `There is no drive ${value.driveLetter}: on this computer.`,
          retryable: false,
          path: value.displayPath,
          osCode: 3,
        },
      };
    }
    if (!volume.ready) {
      return {
        displayPath: value.displayPath,
        targetKind: value.targetKind === "localVolume" ? targetKind : value.targetKind,
        access: "unavailable",
        capacityBytes: null,
        freeBytes: null,
        checkedAt,
        warnings: [],
        error: {
          code: volume.kind === "mapped" ? "MAPPED_DRIVE_DISCONNECTED" : "DEVICE_NOT_READY",
          category: volume.kind === "mapped" ? "network" : "filesystem",
          message:
            volume.kind === "mapped"
              ? `Mapped drive ${volume.driveLetter}: (${volume.remotePath}) is disconnected.`
              : `Drive ${volume.driveLetter}: has no media inserted.`,
          retryable: true,
          path: value.displayPath,
          osCode: volume.kind === "mapped" ? 53 : 21,
        },
      };
    }
    return {
      displayPath: value.displayPath,
      targetKind: value.targetKind === "localVolume" ? targetKind : value.targetKind,
      access: "available",
      filesystem: volume.filesystem,
      capacityBytes: volume.capacityBytes,
      freeBytes: volume.freeBytes,
      checkedAt,
      warnings: [],
    };
  }

  function upsertLocation(request: SaveLocationRequest): SavedLocation {
    const parsed = parseWindowsPath(request.displayPath);
    if (!parsed.ok) {
      throw new AppErrorException(
        validationError(`PATH_${parsed.code}`, parsed.message, request.displayPath),
      );
    }
    checkTargetKind(parsed.value, request.targetKind);
    const requestedExclusions =
      request.defaultExclusions === undefined
        ? undefined
        : validateExclusions(request.defaultExclusions);
    const displayPath = parsed.value.displayPath;
    const key = displayPath.toLowerCase();
    const idx = locations.findIndex((l) => l.displayPath.toLowerCase() === key);
    const existing = locations[idx];
    const next: SavedLocation = {
      locationId: existing?.locationId ?? `loc-${hash(displayPath)}`,
      displayName: request.displayName.trim() || displayPath,
      displayPath,
      targetKind: request.targetKind,
      pinned: request.pinned ?? existing?.pinned ?? false,
      defaultProfile:
        request.defaultProfile ?? existing?.defaultProfile ?? settings.scanDefaults.profile,
      defaultExclusions: requestedExclusions ?? existing?.defaultExclusions ?? [],
      lastScannedAt: existing?.lastScannedAt,
      access: existing?.access ?? "unknown",
    };
    if (existing) locations[idx] = next;
    else locations = [...locations, next];
    persistLocations();
    return { ...next };
  }

  /** AI calls: engine refusals are already typed `AppError`s. */
  const runAi = <T>(fn: () => T): Promise<T> => {
    try {
      return delay(fn());
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  };

  const backend: MockBackend = {
    kind: "mock",
    ai,

    listVolumes: () => delay(MOCK_VOLUMES.map((v) => ({ ...v }))),

    validateLocation: async (request: ValidateLocationRequest) => delay(validate(request.path)),

    listSavedLocations: () => delay(locations.map((l) => ({ ...l }))),

    saveLocation: async (request) => delay(upsertLocation(request)),

    updateSavedLocation: async (locationId, patch: SavedLocationPatch) => {
      const idx = locations.findIndex((l) => l.locationId === locationId);
      const existing = locations[idx];
      if (!existing) {
        throw new AppErrorException(
          validationError("LOCATION_NOT_FOUND", "That saved location no longer exists."),
        );
      }
      const next: SavedLocation = { ...existing };
      if (patch.displayName !== undefined) {
        next.displayName = patch.displayName.trim() || existing.displayPath;
      }
      if (patch.pinned !== undefined) next.pinned = patch.pinned;
      if (patch.defaultProfile !== undefined) next.defaultProfile = patch.defaultProfile;
      if (patch.defaultExclusions !== undefined) {
        next.defaultExclusions = validateExclusions(patch.defaultExclusions);
      }
      locations[idx] = next;
      persistLocations();
      return delay({ ...next });
    },

    removeSavedLocation: (locationId) => {
      locations = locations.filter((l) => l.locationId !== locationId);
      persistLocations();
      return delay(undefined);
    },

    listScans: () => delay(engine.list()),

    getScan: (scanId) => {
      const scan = engine.get(scanId);
      if (!scan) {
        return Promise.reject(
          new AppErrorException(validationError("SCAN_NOT_FOUND", "That scan does not exist.")),
        );
      }
      return delay(scan);
    },

    startScans: async (request: StartScansRequest) => {
      const response: StartScansResponse = { started: [], rejected: [] };
      const invalidExclusion = request.options.exclusions
        .map((e) => validateExclusion(e))
        .find((e): e is string => e !== null);
      if (invalidExclusion) {
        return Promise.reject(
          new AppErrorException(validationError("INVALID_EXCLUSION", invalidExclusion)),
        );
      }
      if (request.targets.length === 0) {
        return Promise.reject(
          new AppErrorException(
            validationError("NO_TARGETS", "Choose at least one location to scan."),
          ),
        );
      }
      const seenPaths = new Set<string>();
      for (const target of request.targets) {
        let validation: LocationValidation;
        try {
          validation = validate(target.displayPath);
        } catch (raw) {
          const error =
            raw instanceof AppErrorException
              ? raw.error
              : validationError("PATH_INVALID", "That path is not valid.", target.displayPath);
          response.rejected.push({ displayPath: target.displayPath, error });
          continue;
        }
        const displayPath = validation.displayPath;
        const key = displayPath.toLowerCase();
        if (seenPaths.has(key)) {
          response.rejected.push({
            displayPath,
            error: validationError(
              "DUPLICATE_TARGET",
              "This location is listed twice.",
              displayPath,
            ),
          });
          continue;
        }
        seenPaths.add(key);
        if (validation.access === "unavailable" && validation.error) {
          response.rejected.push({ displayPath, error: validation.error });
          continue;
        }
        if (engine.isPathActive(displayPath)) {
          response.rejected.push({
            displayPath,
            error: {
              code: "SCAN_ALREADY_RUNNING",
              category: "validation",
              message: "A scan of this location is already running.",
              retryable: false,
              path: displayPath,
            },
          });
          continue;
        }
        counter += 1;
        const scanId = `scan-${now().getTime().toString(36)}-${counter}`;
        const displayName =
          target.displayName?.trim() || defaultDisplayName(displayPath, validation.targetKind);
        engine.start({
          scanId,
          displayName,
          displayPath,
          targetKind: validation.targetKind,
          options: request.options,
          estimatedObjects: engine.knownObjectCount(displayPath),
          failure: validation.access === "denied" ? validation.error : undefined,
        });
        if (target.saveLocation) {
          upsertLocation({
            displayPath,
            targetKind: validation.targetKind,
            displayName,
            defaultProfile: request.options.profile,
            defaultExclusions: request.options.exclusions,
          });
        }
        response.started.push({ scanId, displayPath });
      }
      ensureTimer();
      return delay(response);
    },

    cancelScan: (scanId) => {
      if (!engine.cancel(scanId)) {
        return Promise.reject(
          new AppErrorException(
            validationError("SCAN_NOT_ACTIVE", "That scan is not running any more.", undefined),
          ),
        );
      }
      return delay(undefined);
    },

    pauseScan: (scanId) => {
      try {
        return delay(engine.pause(scanId));
      } catch (error) {
        return Promise.reject(new AppErrorException(lifecycleError(error)));
      }
    },

    resumeScan: (scanId) => {
      try {
        return delay(engine.resume(scanId));
      } catch (error) {
        return Promise.reject(new AppErrorException(lifecycleError(error)));
      }
    },

    getScanDiagnostics: () => {
      const sessions = engine.sessions();
      const running = sessions.filter((s) => s.state === "running" || s.state === "cancelling");
      return delay({
        app: {
          name: "OmniSpace AI",
          version: "0.1.0",
          platform: "windows" as const,
          debugBuild: true,
          scannerAvailable: false,
        },
        generatedAt: now().toISOString(),
        resources: engine.resourceSnapshot(),
        sessions,
        runningScans: running.length,
        queuedScans: sessions.filter((s) => s.state === "queued").length,
        pausedScans: sessions.filter((s) => s.state === "paused").length,
        recordsPerSecond: running.reduce((total, s) => total + s.recordsPerSecond, 0),
        bytesPerSecond: running.reduce((total, s) => total + s.bytesPerSecond, 0),
        peakQueueDepth: sessions.reduce((peak, s) => Math.max(peak, s.metrics.peakQueueDepth), 0),
        backpressureWaits: sessions.reduce((total, s) => total + s.metrics.backpressureWaits, 0),
      });
    },

    /**
     * Simulated diagnostics export. There is no native save dialog in browser
     * preview, so this reports where a real build would have written -- the
     * name it reports still shows the mode, because "was that bundle redacted"
     * is the question a user asks after the fact.
     */
    exportDiagnostics: (request: ExportDiagnosticsRequest) => {
      const stamp = now().toISOString().replace(/[-:]/g, "").replace(/\..*/, "").replace("T", "-");
      const suffix = request.includePaths ? "-with-paths" : "";
      return delay({
        path: `C:\\Users\\mock\\Downloads\\omnispace-diagnostics-${stamp}${suffix}.json`,
        bytes: request.includePaths ? 48_210 : 41_884,
      });
    },

    onScanEvent: (listener) => engine.onEvent(listener),
    onDuplicateEvent: (listener) => duplicates.onEvent(listener),

    startDuplicateRun: (request: StartDuplicateRunRequest) => {
      try {
        const started = duplicates.start(request.config as DuplicateRunConfig);
        ensureTimer();
        return delay(started);
      } catch (error) {
        return Promise.reject(new AppErrorException(duplicateError(error)));
      }
    },
    cancelDuplicateRun: (runId) => runDuplicate(() => duplicates.cancel(runId)),
    listDuplicateRuns: () => delay(duplicates.list()),
    getDuplicateRun: (runId) => runDuplicate(() => duplicates.get(runId)),
    deleteDuplicateRun: (runId) => runDuplicate(() => duplicates.delete(runId)),
    getDuplicateGroups: ({ runId, page }) => runDuplicate(() => duplicates.groupsPage(runId, page)),
    getDuplicateGroupFiles: ({ runId, groupId, page }) =>
      runDuplicate(() => duplicates.groupFilesPage(runId, groupId, page)),
    getDuplicateFailures: ({ runId, page }) =>
      runDuplicate(() => duplicates.failuresPage(runId, page)),
    onOperationEvent: (listener) => operations.onEvent(listener),
    getOperationCapabilities: (forPath?: string) => delay(operations.capabilities(forPath)),
    previewOperation: (plan: OperationPlan) => runOperation(() => operations.preview(plan)),
    discardOperationPreview: (operationId: string) =>
      runOperation(() => operations.discard(operationId)),
    executeOperation: (operationId: string) =>
      runOperation(() => {
        const record = operations.execute(operationId);
        ensureTimer();
        return record;
      }),
    cancelOperation: (operationId: string) => runOperation(() => operations.cancel(operationId)),
    listOperations: (limit?: number) => delay(operations.list(limit)),
    getOperation: (operationId: string) => runOperation(() => operations.get(operationId)),
    getOperationItems: ({ operationId, page }: { operationId: string; page: PageRequest }) =>
      runOperation(() => operations.itemsPage(operationId, page)),
    deleteOperation: (operationId: string) => runOperation(() => operations.delete(operationId)),
    resolveQuarantineRoots: (items: OperationItemRef[]) =>
      runOperation(() => resolveQuarantineRoots(items)),
    pickDestination: (kind: DestinationPickKind, startIn: string | null) =>
      delay(pickDestinationScript(kind, startIn)),

    onElevationEvent: (listener) => elevation.onEvent(listener),
    getElevationCapabilities: () => delay(elevation.capabilities()),
    getDeniedPaths: ({ scanId, limit }: { scanId: string; limit: number }) =>
      runElevation(() => elevation.deniedPaths(scanId, limit)),
    startElevatedScan: ({ scanId, root }: { scanId: string; root: string }) =>
      runElevation(() => {
        const task = elevation.start(scanId, root);
        ensureTimer();
        return task;
      }),
    cancelElevatedTask: ({ taskId }: { taskId: string }) =>
      runElevation(() => elevation.cancel(taskId)),

    onImportExportEvent: (listener) => importExport.onEvent(listener),
    exportScan: (request: ExportScanRequest) =>
      runImportExport(() => importExport.exportScan(request)),
    importScan: (sourcePath: string | null) =>
      runImportExport(() => importExport.importScan(sourcePath)),
    exportCsv: (request: ExportReportRequest) =>
      runImportExport(() => importExport.exportCsv(request)),
    exportXlsx: (request: ExportReportRequest) =>
      runImportExport(() => importExport.exportXlsx(request)),
    cancelImportExport: (jobId: string) =>
      runImportExport(() => importExport.cancelImportExport(jobId)),
    onFileDrop: (listener) => {
      dropListeners.add(listener);
      return () => dropListeners.delete(listener);
    },

    getScopeSummary: ({ scanId, nodeId }) => run(() => query.scopeSummary(scanId, nodeId)),
    listChildren: ({ scanId, parentId, sort, page }) =>
      run(() => query.listChildren(scanId, parentId, sort, page)),
    getLargestFiles: ({ scanId, scope, limit }) =>
      run(() => query.largestFiles(scanId, scope, limit)),
    searchNodes: ({ scanId, request }) => run(() => query.searchNodes(scanId, request)),
    getExtensionBreakdown: ({ scanId, scope, limit }) =>
      run(() => query.extensionBreakdown(scanId, scope, limit)),
    getAgeBreakdown: ({ scanId, request }) => run(() => query.ageBreakdown(scanId, request)),
    getOwnerBreakdown: ({ scanId, request }) => run(() => query.ownerBreakdown(scanId, request)),
    getScanErrors: ({ scanId, page }) => run(() => query.scanErrors(scanId, page)),
    getNodeAncestry: ({ scanId, nodeId }) => run(() => query.nodeAncestry(scanId, nodeId)),

    getAppSettings: () => delay(structuredClone(settings)),

    updateAppSettings: (next) => {
      settings = clampSettings(next);
      writeJson(storage, SETTINGS_KEY, settings);
      return delay(structuredClone(settings));
    },

    getAiStatus: () => runAi(() => ai.status()),
    updateAiSettings: (patch) => runAi(() => ai.updateSettings(patch)),
    setAiApiKey: (key) => runAi(() => ai.setApiKey(key)),
    clearAiApiKey: () => runAi(() => ai.clearApiKey()),
    listAiModels: () => runAi(() => ai.listModels()),
    testAiConnection: () => runAi(() => ai.testConnection()),
    sendAiChat: (request) => runAi(() => ai.chat(request, emitAiEvent)),
    onAiEvent(listener) {
      aiListeners.add(listener);
      return () => aiListeners.delete(listener);
    },
    cancelAiRequest: () => delay(undefined),

    tick(steps = 1) {
      for (let i = 0; i < steps; i++) {
        engine.tick();
        duplicates.tick();
        operations.tick();
        elevation.tick();
      }
    },

    simulateDisconnect(scanId) {
      engine.simulateDisconnect(scanId);
    },

    simulateFileDrop(paths) {
      const event: FileDropEvent = { type: "drop", paths };
      dropListeners.forEach((listener) => listener(event));
    },

    dispose() {
      if (timer !== undefined) clearInterval(timer);
      timer = undefined;
      duplicates.dispose();
      operations.dispose();
      elevation.dispose();
      importExport.dispose();
      dropListeners.clear();
    },
  };
  return backend;
}

function defaultDisplayName(displayPath: string, kind: TargetKind): string {
  if (kind === "uncPath") {
    const parts = displayPath.replace(/^\\\\/, "").split("\\");
    return `${parts[0] ?? ""} ${parts.slice(1).join("\\")}`.trim();
  }
  const volume = MOCK_VOLUMES.find((v) => v.rootPath === displayPath);
  if (volume)
    return `${volume.driveLetter}: ${volume.label || (volume.kind === "mapped" ? "Mapped drive" : "Volume")}`;
  return displayPath;
}

function hash(input: string): string {
  let h = 5381;
  for (let i = 0; i < input.length; i++) h = (h * 33) ^ input.charCodeAt(i);
  return (h >>> 0).toString(36);
}
