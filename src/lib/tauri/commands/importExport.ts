import type {
  ExportOutcome,
  ExportReportRequest,
  ExportScanRequest,
  ImportOutcome,
} from "../dto/importExport";
import { COMMANDS, invokeCommand } from "../invoke";

/**
 * Full `.omniscan` snapshot of one scan. Opens a native "save" dialog on the
 * Rust side; `null` means the user dismissed it, not an error.
 */
export function exportScan(request: ExportScanRequest): Promise<ExportOutcome | null> {
  return invokeCommand<ExportOutcome | null, { request: ExportScanRequest }>(COMMANDS.exportScan, {
    request,
  });
}

/**
 * Import a `.omniscan` package. `sourcePath === null` opens a native "open"
 * dialog on the Rust side (browse); a supplied path is used for drag-and-drop
 * and is validated hard before anything is touched. `null` back means the
 * dialog was dismissed, not an error.
 */
export function importScan(sourcePath: string | null): Promise<ImportOutcome | null> {
  return invokeCommand<ImportOutcome | null, { sourcePath: string | null }>(COMMANDS.importScan, {
    sourcePath,
  });
}

/** Current view as CSV. `null` means the save dialog was dismissed. */
export function exportCsv(request: ExportReportRequest): Promise<ExportOutcome | null> {
  return invokeCommand<ExportOutcome | null, { request: ExportReportRequest }>(COMMANDS.exportCsv, {
    request,
  });
}

/** Current view as an XLSX analysis workbook. `null` means the dialog was dismissed. */
export function exportXlsx(request: ExportReportRequest): Promise<ExportOutcome | null> {
  return invokeCommand<ExportOutcome | null, { request: ExportReportRequest }>(
    COMMANDS.exportXlsx,
    { request },
  );
}

export function cancelImportExport(jobId: string): Promise<void> {
  return invokeCommand<void, { jobId: string }>(COMMANDS.cancelImportExport, { jobId });
}
