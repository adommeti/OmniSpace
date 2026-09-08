import type {
  AgeBreakdown,
  AiChatRequest,
  AiConnectionTest,
  AiEvent,
  AiModel,
  AiSettingsPatch,
  AiStatus,
  AnalystAnswer,
  DuplicateEvent,
  DuplicateFailure,
  DuplicateFile,
  DuplicateGroup,
  DuplicateRun,
  ElevationCapabilities,
  ElevationDeniedPath,
  ElevationTask,
  AgeBreakdownRequest,
  AppSettings,
  Breakdown,
  DestinationPickKind,
  ExportDiagnosticsRequest,
  ExportOutcome,
  ExportReportRequest,
  ExportScanRequest,
  ExtensionStat,
  FileDropEvent,
  ImportExportProgress,
  ImportOutcome,
  LocationValidation,
  NodeEntry,
  OwnerBreakdownRequest,
  OwnerStat,
  Page,
  PageRequest,
  ScanErrorEntry,
  ScopeSummary,
  OperationCapabilities,
  OperationEvent,
  OperationItemRecord,
  OperationItemRef,
  OperationPlan,
  OperationPreview,
  OperationRecord,
  QuarantineRootEntry,
  StartDuplicateRunRequest,
  SearchRequest,
  SearchResult,
  SortSpec,
  SavedLocation,
  SavedLocationPatch,
  SaveLocationRequest,
  ScanDiagnostics,
  ScanEvent,
  ScanSummary,
  StartScansRequest,
  StartScansResponse,
  ValidateLocationRequest,
  VolumeInfo,
} from "@/lib/tauri";

export type Unsubscribe = () => void;

/**
 * The typed contract every feature talks to. `createTauriBackend()` maps it
 * onto Tauri commands/events; `createMockBackend()` simulates the same
 * behaviour in-process for browser preview, macOS/Linux development and tests.
 *
 * Read-only-by-design: nothing here mutates the filesystem.
 */
export interface OmniSpaceBackend {
  readonly kind: "tauri" | "mock";

  listVolumes(): Promise<VolumeInfo[]>;
  validateLocation(request: ValidateLocationRequest): Promise<LocationValidation>;

  listSavedLocations(): Promise<SavedLocation[]>;
  saveLocation(request: SaveLocationRequest): Promise<SavedLocation>;
  updateSavedLocation(locationId: string, patch: SavedLocationPatch): Promise<SavedLocation>;
  removeSavedLocation(locationId: string): Promise<void>;

  listScans(): Promise<ScanSummary[]>;
  getScan(scanId: string): Promise<ScanSummary>;
  startScans(request: StartScansRequest): Promise<StartScansResponse>;
  cancelScan(scanId: string): Promise<void>;
  /** Park an enumerating scan (rejects with `SCAN_NOT_PAUSABLE` if too late). */
  pauseScan(scanId: string): Promise<ScanSummary>;
  resumeScan(scanId: string): Promise<ScanSummary>;
  /**
   * Worker budgets, queue pressure and throughput for the scan dashboard and
   * the diagnostics screen. Unredacted by design: this is the user looking at
   * their own machine.
   */
  getScanDiagnostics(): Promise<ScanDiagnostics>;
  /** Bounded stream of scan state/progress changes. */
  onScanEvent(listener: (event: ScanEvent) => void): Unsubscribe;

  // ---- Diagnostics export (Phase 15) --------------------------------------
  // The one place diagnostics leave the machine, so the policy is explicit
  // rather than implied. `includePaths: false` -- the default the UI offers --
  // replaces every path and path-derived name with a token derived from a
  // salt generated for that export and never written to the file. `null` back
  // means the user dismissed the native save dialog, not an error.

  exportDiagnostics(request: ExportDiagnosticsRequest): Promise<ExportOutcome | null>;

  getAppSettings(): Promise<AppSettings>;
  updateAppSettings(settings: AppSettings): Promise<AppSettings>;

  // ---- Query service (Phase 03 contract, Phase 07 consumers) ---------------
  // Every method is bounded: pages are clamped to MAX_PAGE_SIZE and breakdowns
  // to MAX_BREAKDOWN_LIMIT on the Rust side; nothing returns "all files".

  getScopeSummary(args: { scanId: string; nodeId?: number | null }): Promise<ScopeSummary>;
  listChildren(args: {
    scanId: string;
    /** `null` lists the scan root(s). */
    parentId: number | null;
    sort: SortSpec;
    page: PageRequest;
  }): Promise<Page<NodeEntry>>;
  getLargestFiles(args: {
    scanId: string;
    scope?: number | null;
    limit: number;
  }): Promise<Breakdown<NodeEntry>>;
  searchNodes(args: { scanId: string; request: SearchRequest }): Promise<SearchResult>;
  getExtensionBreakdown(args: {
    scanId: string;
    scope?: number | null;
    limit: number;
  }): Promise<Breakdown<ExtensionStat>>;
  getAgeBreakdown(args: { scanId: string; request: AgeBreakdownRequest }): Promise<AgeBreakdown>;
  getOwnerBreakdown(args: {
    scanId: string;
    request: OwnerBreakdownRequest;
  }): Promise<Breakdown<OwnerStat>>;
  getScanErrors(args: { scanId: string; page: PageRequest }): Promise<Page<ScanErrorEntry>>;
  /** Root-to-node chain for breadcrumbs / route restoration (bounded by depth). */
  getNodeAncestry(args: { scanId: string; nodeId: number }): Promise<NodeEntry[]>;

  // ---- Duplicates (Phase 09) ---------------------------------------------
  // Staged and explicit: nothing here reads file contents until the user calls
  // `startDuplicateRun`, and no method suggests which member to remove.

  startDuplicateRun(request: StartDuplicateRunRequest): Promise<DuplicateRun>;
  cancelDuplicateRun(runId: string): Promise<void>;
  listDuplicateRuns(): Promise<DuplicateRun[]>;
  getDuplicateRun(runId: string): Promise<DuplicateRun>;
  /** Removes the run and its results database; never touches source files. */
  deleteDuplicateRun(runId: string): Promise<void>;
  getDuplicateGroups(args: { runId: string; page: PageRequest }): Promise<Page<DuplicateGroup>>;
  getDuplicateGroupFiles(args: {
    runId: string;
    groupId: number;
    page: PageRequest;
  }): Promise<Page<DuplicateFile>>;
  getDuplicateFailures(args: { runId: string; page: PageRequest }): Promise<Page<DuplicateFailure>>;
  /** Bounded stream of duplicate-run state/progress changes. */
  onDuplicateEvent(listener: (event: DuplicateEvent) => void): Unsubscribe;

  // ---- File operations (Phase 10) -----------------------------------------
  // Manual only. Nothing mutates a path except `executeOperation`, and it can
  // only run a plan that `previewOperation` already described to the user.

  getOperationCapabilities(forPath?: string): Promise<OperationCapabilities>;
  previewOperation(plan: OperationPlan): Promise<OperationPreview>;
  /**
   * Releases a preview the user dismissed without confirming, so the resolved
   * items behind it stop occupying memory. Succeeds whether or not the preview
   * was still held -- callers are close handlers, not transactions.
   */
  discardOperationPreview(operationId: string): Promise<void>;
  /** Runs a previewed plan. Every item is revalidated before it is touched. */
  executeOperation(operationId: string): Promise<OperationRecord>;
  cancelOperation(operationId: string): Promise<void>;
  listOperations(limit?: number): Promise<OperationRecord[]>;
  getOperation(operationId: string): Promise<OperationRecord>;
  getOperationItems(args: {
    operationId: string;
    page: PageRequest;
  }): Promise<Page<OperationItemRecord>>;
  /** Removes the journal entry only; never touches a file. */
  deleteOperation(operationId: string): Promise<void>;
  /** One row per share (or local drive) in the selection; suggested rows carry `suggested: true`. */
  resolveQuarantineRoots(items: OperationItemRef[]): Promise<QuarantineRootEntry[]>;
  /** Native picker. `null` means the user dismissed it. */
  pickDestination(kind: DestinationPickKind, startIn: string | null): Promise<string | null>;
  /** Bounded stream of operation state/progress changes. */
  onOperationEvent(listener: (event: OperationEvent) => void): Unsubscribe;

  // ---- Import/export (Phase 11) -------------------------------------------
  // The webview never supplies a filesystem destination: every export names a
  // scan/report and the backend reports where it wrote. `null` back from any
  // of the four means the user dismissed the native dialog -- a normal
  // outcome, not an error.

  /** Full `.omniscan` snapshot of one scan. */
  exportScan(request: ExportScanRequest): Promise<ExportOutcome | null>;
  /** `sourcePath === null` opens a native picker (browse); a path is drag-and-drop. */
  importScan(sourcePath: string | null): Promise<ImportOutcome | null>;
  /** Current view (filter/sort/scope) as CSV. */
  exportCsv(request: ExportReportRequest): Promise<ExportOutcome | null>;
  /** Current view as an XLSX analysis workbook. */
  exportXlsx(request: ExportReportRequest): Promise<ExportOutcome | null>;
  cancelImportExport(jobId: string): Promise<void>;
  /** Bounded stream of import/export job progress and phase transitions. */
  onImportExportEvent(listener: (event: ImportExportProgress) => void): Unsubscribe;
  /**
   * Native file drag/drop over the window (`tauri://drag-*`). The dialog
   * picks the `.omniscan` path from the dropped list; the backend still
   * validates it hard through the same `importScan` path as browse.
   */
  onFileDrop(listener: (event: FileDropEvent) => void): Unsubscribe;

  // ---- AI provider (Phase 12) ---------------------------------------------
  // Configuration only: the key goes in via `setAiApiKey` and never comes back
  // out. No method here returns, stores or logs it, and the frontend keeps no
  // copy — not in state, not in localStorage (PRD FR-1102).

  getAiStatus(): Promise<AiStatus>;
  updateAiSettings(patch: AiSettingsPatch): Promise<AiStatus>;
  /** Hands the key to the backend's OS credential store. Returns status only. */
  setAiApiKey(key: string): Promise<AiStatus>;
  clearAiApiKey(): Promise<AiStatus>;
  /** Provider model discovery; cached backend-side (PRD FR-1103). */
  listAiModels(refresh?: boolean): Promise<AiModel[]>;
  testAiConnection(): Promise<AiConnectionTest>;
  cancelAiRequest(): Promise<void>;

  // ---- AI analyst (Phase 13) ----------------------------------------------
  // Read-only. Every tool the model can call queries the scan index; there is
  // no method here, and no tool behind it, that changes anything on disk
  // (PRD FR-1104, ADR-014).

  /**
   * Ask a question. Resolves with the finished answer; progress arrives on
   * `onAiEvent` first, so the UI can stream rather than wait.
   */
  sendAiChat(request: AiChatRequest): Promise<AnalystAnswer>;
  /** Answer deltas, tool chips and lifecycle transitions for a question. */
  onAiEvent(listener: (event: AiEvent) => void): Unsubscribe;

  // ---- Elevation (Phase 14) -----------------------------------------------
  // Four methods, and none of them is a privileged command runner. The only
  // thing the frontend can request is "read this one folder again, with
  // administrator rights"; the root and the verb set are fixed by the backend
  // when it launches the helper, before any byte of this contract is read, so
  // nothing here can widen what an elevation authorises (ADR-015 decision 6).
  //
  // A declined prompt is a normal outcome. `startElevatedScan` resolves with a
  // task in state `declined` rather than rejecting, because the user answering
  // "No" is a decision, not a failure.

  getElevationCapabilities(): Promise<ElevationCapabilities>;
  /** Paths this scan could not read, so the UI can say what elevation would recover. */
  getDeniedPaths(args: { scanId: string; limit: number }): Promise<ElevationDeniedPath[]>;
  /** One prompt, one folder. A second root needs a second call and a second prompt. */
  startElevatedScan(args: { scanId: string; root: string }): Promise<ElevationTask>;
  cancelElevatedTask(args: { taskId: string }): Promise<ElevationTask>;
  /** Bounded stream of elevated-task state changes (`elevation://state`). */
  onElevationEvent(listener: (task: ElevationTask) => void): Unsubscribe;
}
