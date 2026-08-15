import {
  locationCommands,
  scanCommands,
  settingsCommands,
  subscribe,
  type ScanEvent,
} from "@/lib/tauri";

import type { OmniSpaceBackend } from "./types";

/**
 * Real backend: thin mapping onto typed Tauri command wrappers. The Rust
 * handlers for these commands ship with the Windows scanner phase; until then
 * calls reject with a typed `AppError` from the IPC layer.
 */
export function createTauriBackend(): OmniSpaceBackend {
  return {
    kind: "tauri",
    listVolumes: locationCommands.listVolumes,
    validateLocation: locationCommands.validateLocation,
    listSavedLocations: locationCommands.listSavedLocations,
    saveLocation: locationCommands.saveLocation,
    updateSavedLocation: locationCommands.updateSavedLocation,
    removeSavedLocation: locationCommands.removeSavedLocation,
    listScans: scanCommands.listScans,
    getScan: scanCommands.getScan,
    startScans: scanCommands.startScans,
    cancelScan: scanCommands.cancelScan,
    onScanEvent(listener) {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      // Both channels carry the same payload shape (ARCHITECTURE.md §21).
      const pending = Promise.all([
        subscribe<ScanEvent>("scan://progress", listener),
        subscribe<ScanEvent>("scan://state", listener),
      ]);
      void pending.then((fns) => {
        unlisten = () => fns.forEach((fn) => fn());
        if (disposed) unlisten();
      });
      return () => {
        disposed = true;
        unlisten?.();
      };
    },
    getAppSettings: settingsCommands.getAppSettings,
    updateAppSettings: settingsCommands.updateAppSettings,
  };
}
