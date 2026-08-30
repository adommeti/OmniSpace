import { invoke, isTauri } from "@tauri-apps/api/core";

import { AppErrorException, RUNTIME_UNAVAILABLE, toAppError } from "./errors";

/**
 * Names of every Tauri command the frontend may call. Adding a command means
 * adding it here AND to `src-tauri/src/commands/mod.rs`.
 */
export const COMMANDS = {
  getAppInfo: "get_app_info",
  // Locations (Phase 02 contract; Rust handlers land with the Windows scanner).
  listVolumes: "list_volumes",
  validateLocation: "validate_location",
  listSavedLocations: "list_saved_locations",
  saveLocation: "save_location",
  updateSavedLocation: "update_saved_location",
  removeSavedLocation: "remove_saved_location",
  // Scans
  listScans: "list_scans",
  getScan: "get_scan",
  startScans: "start_scans",
  cancelScan: "cancel_scan",
  pauseScan: "pause_scan",
  resumeScan: "resume_scan",
  getScanDiagnostics: "get_scan_diagnostics",
  // Diagnostics export (Phase 15). Redacted unless `includePaths` is set:
  // paths become per-export tokens, never partially masked text.
  exportDiagnostics: "export_diagnostics",
  // Query service (Phase 03)
  getScopeSummary: "get_scope_summary",
  listChildren: "list_children",
  getLargestFiles: "get_largest_files",
  searchNodes: "search_nodes",
  getExtensionBreakdown: "get_extension_breakdown",
  getAgeBreakdown: "get_age_breakdown",
  getOwnerBreakdown: "get_owner_breakdown",
  getScanErrors: "get_scan_errors",
  getNodeAncestry: "get_node_ancestry",
  // Duplicates (Phase 09)
  startDuplicateRun: "start_duplicate_run",
  cancelDuplicateRun: "cancel_duplicate_run",
  listDuplicateRuns: "list_duplicate_runs",
  getDuplicateRun: "get_duplicate_run",
  deleteDuplicateRun: "delete_duplicate_run",
  getDuplicateGroups: "get_duplicate_groups",
  getDuplicateGroupFiles: "get_duplicate_group_files",
  getDuplicateFailures: "get_duplicate_failures",
  // File operations (Phase 10)
  getOperationCapabilities: "get_operation_capabilities",
  previewOperation: "preview_operation",
  discardOperationPreview: "discard_operation_preview",
  executeOperation: "execute_operation",
  cancelOperation: "cancel_operation",
  listOperations: "list_operations",
  getOperation: "get_operation",
  getOperationItems: "get_operation_items",
  deleteOperation: "delete_operation",
  resolveQuarantineRoots: "resolve_quarantine_roots",
  // Native destination picker (spec §3). `null` back means dismissed.
  pickDestination: "pick_destination",
  // Non-secret settings
  getAppSettings: "get_app_settings",
  updateAppSettings: "update_app_settings",
  // Import/export (Phase 11)
  exportScan: "export_scan",
  importScan: "import_scan",
  exportCsv: "export_csv",
  exportXlsx: "export_xlsx",
  cancelImportExport: "cancel_import_export",
  // AI provider (Phase 12). `setAiApiKey` is the only command that carries a
  // secret, and it only carries it inward.
  getAiStatus: "get_ai_status",
  updateAiSettings: "update_ai_settings",
  setAiApiKey: "set_ai_api_key",
  clearAiApiKey: "clear_ai_api_key",
  listAiModels: "list_ai_models",
  testAiConnection: "test_ai_connection",
  // AI analyst (Phase 13). Read-only: every tool the model can reach queries
  // the scan index, and none of them mutates anything (ADR-014).
  sendAiChat: "send_ai_chat",
  cancelAiRequest: "cancel_ai_request",
  // Elevation (Phase 14). Exactly four verbs, and none of them runs anything:
  // the frontend asks about capability, asks what was denied, requests one
  // scoped elevated scan, and cancels it. There is deliberately no generic
  // privileged command here (ARCHITECTURE.md §11, ADR-015).
  getElevationCapabilities: "get_elevation_capabilities",
  getDeniedPaths: "get_denied_paths",
  startElevatedScan: "start_elevated_scan",
  cancelElevatedTask: "cancel_elevated_task",
} as const;

export type CommandName = (typeof COMMANDS)[keyof typeof COMMANDS];

export function isBackendAvailable(): boolean {
  return isTauri();
}

/**
 * Single choke point for IPC. Feature code must never import `@tauri-apps/api`
 * directly (enforced by ESLint); it calls typed functions in `./commands/*`
 * which delegate here.
 */
export async function invokeCommand<TResult, TArgs extends Record<string, unknown> | undefined>(
  command: CommandName,
  args?: TArgs,
): Promise<TResult> {
  if (!isBackendAvailable()) {
    throw new AppErrorException(RUNTIME_UNAVAILABLE);
  }
  try {
    return await invoke<TResult>(command, args);
  } catch (raw) {
    throw new AppErrorException(toAppError(raw));
  }
}
