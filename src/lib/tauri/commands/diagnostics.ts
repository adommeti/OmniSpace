import type { ExportDiagnosticsRequest } from "../dto/diagnostics";
import type { ExportOutcome } from "../dto/importExport";
import { COMMANDS, invokeCommand } from "../invoke";

/**
 * Write a diagnostics bundle to a file the user picks.
 *
 * Like every other export in this application, the native "save" dialog is
 * opened on the Rust side and the webview never supplies a path (ADR-012
 * decision 7). `null` means the user dismissed the dialog -- a normal outcome,
 * not an error.
 */
export function exportDiagnostics(
  request: ExportDiagnosticsRequest,
): Promise<ExportOutcome | null> {
  return invokeCommand<ExportOutcome | null, { request: ExportDiagnosticsRequest }>(
    COMMANDS.exportDiagnostics,
    { request },
  );
}
