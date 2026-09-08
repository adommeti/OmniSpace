import {
  aiCommands,
  diagnosticsCommands,
  duplicateCommands,
  elevationCommands,
  importExportCommands,
  locationCommands,
  operationCommands,
  queryCommands,
  scanCommands,
  settingsCommands,
  subscribe,
  subscribeFileDrop,
  type AiEvent,
  type DuplicateEvent,
  type ElevationTask,
  type FileDropEvent,
  type ImportExportProgress,
  type OperationEvent,
  type ScanEvent,
} from "@/lib/tauri";

import type { OmniSpaceBackend } from "./types";

/**
 * Real backend: thin mapping onto typed Tauri command wrappers. Scan lifecycle
 * (`list_scans`, `get_scan`, `start_scans`, `cancel_scan`, `scan://*` events)
 * and the query family exist in Rust (Phases 03–04, mock scanner on every
 * platform until the Windows enumerator lands); location and settings
 * commands are backed by the catalog DB, with volume enumeration returning
 * an empty list on non-Windows platforms by design (see ADR-005).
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
    pauseScan: scanCommands.pauseScan,
    resumeScan: scanCommands.resumeScan,
    getScanDiagnostics: scanCommands.getScanDiagnostics,
    exportDiagnostics: diagnosticsCommands.exportDiagnostics,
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
    getScopeSummary: queryCommands.getScopeSummary,
    listChildren: queryCommands.listChildren,
    getLargestFiles: queryCommands.getLargestFiles,
    searchNodes: queryCommands.searchNodes,
    getExtensionBreakdown: queryCommands.getExtensionBreakdown,
    getAgeBreakdown: queryCommands.getAgeBreakdown,
    getOwnerBreakdown: queryCommands.getOwnerBreakdown,
    getScanErrors: queryCommands.getScanErrors,
    getNodeAncestry: queryCommands.getNodeAncestry,
    startDuplicateRun: duplicateCommands.startDuplicateRun,
    cancelDuplicateRun: duplicateCommands.cancelDuplicateRun,
    listDuplicateRuns: duplicateCommands.listDuplicateRuns,
    getDuplicateRun: duplicateCommands.getDuplicateRun,
    deleteDuplicateRun: duplicateCommands.deleteDuplicateRun,
    getDuplicateGroups: duplicateCommands.getDuplicateGroups,
    getDuplicateGroupFiles: duplicateCommands.getDuplicateGroupFiles,
    getDuplicateFailures: duplicateCommands.getDuplicateFailures,
    onDuplicateEvent(listener) {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      const pending = Promise.all([
        subscribe<DuplicateEvent>("duplicates://progress", listener),
        subscribe<DuplicateEvent>("duplicates://state", listener),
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
    getOperationCapabilities: operationCommands.getOperationCapabilities,
    previewOperation: operationCommands.previewOperation,
    discardOperationPreview: operationCommands.discardOperationPreview,
    executeOperation: operationCommands.executeOperation,
    cancelOperation: operationCommands.cancelOperation,
    listOperations: operationCommands.listOperations,
    getOperation: operationCommands.getOperation,
    getOperationItems: operationCommands.getOperationItems,
    deleteOperation: operationCommands.deleteOperation,
    resolveQuarantineRoots: operationCommands.resolveQuarantineRoots,
    pickDestination: operationCommands.pickDestination,
    onOperationEvent(listener) {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      const pending = Promise.all([
        subscribe<OperationEvent>("operations://progress", listener),
        subscribe<OperationEvent>("operations://state", listener),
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
    getAiStatus: aiCommands.getAiStatus,
    updateAiSettings: aiCommands.updateAiSettings,
    setAiApiKey: aiCommands.setAiApiKey,
    clearAiApiKey: aiCommands.clearAiApiKey,
    listAiModels: aiCommands.listAiModels,
    testAiConnection: aiCommands.testAiConnection,
    sendAiChat: aiCommands.sendAiChat,
    cancelAiRequest: aiCommands.cancelAiRequest,
    onAiEvent(listener) {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      const pending = Promise.all([
        subscribe<AiEvent>("ai://delta", listener),
        subscribe<AiEvent>("ai://state", listener),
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
    getElevationCapabilities: elevationCommands.getElevationCapabilities,
    getDeniedPaths: elevationCommands.getDeniedPaths,
    startElevatedScan: elevationCommands.startElevatedScan,
    cancelElevatedTask: elevationCommands.cancelElevatedTask,
    onElevationEvent(listener) {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      // One channel only: elevated tasks report state transitions, not
      // progress. Rust wraps the task in an `ElevationEvent { task }`
      // envelope; it is unwrapped here so the backend contract stays "a task
      // arrived" and no feature has to know about the envelope.
      const pending = subscribe<ElevationTask | { task: ElevationTask }>(
        "elevation://state",
        (payload) => listener("task" in payload ? payload.task : payload),
      );
      void pending.then((fn) => {
        unlisten = fn;
        if (disposed) unlisten();
      });
      return () => {
        disposed = true;
        unlisten?.();
      };
    },
    exportScan: importExportCommands.exportScan,
    importScan: importExportCommands.importScan,
    exportCsv: importExportCommands.exportCsv,
    exportXlsx: importExportCommands.exportXlsx,
    cancelImportExport: importExportCommands.cancelImportExport,
    onImportExportEvent(listener) {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      const pending = Promise.all([
        subscribe<ImportExportProgress>("importExport://progress", listener),
        subscribe<ImportExportProgress>("importExport://state", listener),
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
    onFileDrop(listener: (event: FileDropEvent) => void) {
      let disposed = false;
      let unlisten: (() => void) | undefined;
      const pending = subscribeFileDrop(listener);
      void pending.then((fn) => {
        unlisten = fn;
        if (disposed) unlisten();
      });
      return () => {
        disposed = true;
        unlisten?.();
      };
    },
  };
}
