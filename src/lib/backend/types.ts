import type {
  AgeBreakdown,
  AgeBreakdownRequest,
  AppSettings,
  Breakdown,
  ExtensionStat,
  LocationValidation,
  NodeEntry,
  OwnerBreakdownRequest,
  OwnerStat,
  Page,
  PageRequest,
  ScanErrorEntry,
  ScopeSummary,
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
  /** Worker budgets, queue pressure and throughput for the scan dashboard. */
  getScanDiagnostics(): Promise<ScanDiagnostics>;
  /** Bounded stream of scan state/progress changes. */
  onScanEvent(listener: (event: ScanEvent) => void): Unsubscribe;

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
}
