import { useMutation } from "@tanstack/react-query";

import { useBackend } from "@/lib/backend";
import type { ExportDiagnosticsRequest, ExportOutcome } from "@/lib/tauri";

export const diagnosticsKeys = {
  all: ["diagnostics"] as const,
  export: () => [...diagnosticsKeys.all, "export"] as const,
};

/**
 * Write a diagnostics bundle. Resolves with `null` when the user dismisses the
 * native save dialog -- a decision, not a failure, so it must not surface as
 * an error.
 */
export function useExportDiagnostics() {
  const backend = useBackend();
  return useMutation<ExportOutcome | null, unknown, ExportDiagnosticsRequest>({
    mutationFn: (request) => backend.exportDiagnostics(request),
  });
}
