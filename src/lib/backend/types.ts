import type {
  AppSettings,
  LocationValidation,
  SavedLocation,
  SavedLocationPatch,
  SaveLocationRequest,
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
  /** Bounded stream of scan state/progress changes. */
  onScanEvent(listener: (event: ScanEvent) => void): Unsubscribe;

  getAppSettings(): Promise<AppSettings>;
  updateAppSettings(settings: AppSettings): Promise<AppSettings>;
}
