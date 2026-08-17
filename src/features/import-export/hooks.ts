import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";

import { scanKeys } from "@/features/scans/hooks";
import { useBackend } from "@/lib/backend";
import type {
  ExportReportRequest,
  ExportScanRequest,
  ImportExportProgress,
  JobKind,
} from "@/lib/tauri";

/** Full `.omniscan` snapshot export. Resolves `null` if the save dialog was dismissed. */
export function useExportScan() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (request: ExportScanRequest) => backend.exportScan(request),
  });
}

/**
 * Imports a `.omniscan` package. A successful import (non-null outcome)
 * invalidates the scan list so the new offline snapshot appears without a
 * manual refresh; a dismissed dialog (`null`) touches nothing.
 */
export function useImportScan() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (sourcePath: string | null) => backend.importScan(sourcePath),
    onSuccess: (outcome) => {
      if (outcome) void client.invalidateQueries({ queryKey: scanKeys.list() });
    },
  });
}

export function useExportCsv() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (request: ExportReportRequest) => backend.exportCsv(request),
  });
}

export function useExportXlsx() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (request: ExportReportRequest) => backend.exportXlsx(request),
  });
}

export function useCancelImportExport() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (jobId: string) => backend.cancelImportExport(jobId),
  });
}

/**
 * Latest progress event for a job of the given kind while `active` is true.
 * There is at most one import/export job running at a time from this UI, so
 * kind alone is enough to pick out "the current one" without knowing its id
 * up front — the id only becomes known once the first event arrives.
 */
export function useImportExportProgress(kind: JobKind, active: boolean) {
  const backend = useBackend();
  const [progress, setProgress] = useState<ImportExportProgress | null>(null);

  useEffect(() => {
    if (!active) return undefined;
    return backend.onImportExportEvent((event) => {
      if (event.kind === kind) setProgress(event);
    });
  }, [backend, kind, active]);

  // Nulled out (rather than reset inside the effect) so a stale event from a
  // previous job never leaks into the next one's "Preparing…" state.
  return active ? progress : null;
}
