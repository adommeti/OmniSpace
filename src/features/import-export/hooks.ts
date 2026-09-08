import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";

import { scanKeys } from "@/features/scans/hooks";
import { useBackend } from "@/lib/backend";
import type {
  ExportReportRequest,
  ExportScanRequest,
  FileDropEvent,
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
 *
 * The backend emits a job's terminal Done/Cancelled/Failed event before the
 * command resolves, so by the time `active` drops the last event stored here
 * is the finished job's. Each new active window therefore starts from `null`
 * (reset during render, keyed on the window), so that event is never shown as
 * the next job's progress or its jobId offered to Stop.
 */
export function useImportExportProgress(kind: JobKind, active: boolean) {
  const backend = useBackend();
  const [progress, setProgress] = useState<ImportExportProgress | null>(null);

  const windowKey = active ? kind : null;
  const [seenWindow, setSeenWindow] = useState(windowKey);
  if (windowKey !== seenWindow) {
    setSeenWindow(windowKey);
    setProgress(null);
  }

  useEffect(() => {
    if (!active) return undefined;
    return backend.onImportExportEvent((event) => {
      if (event.kind === kind) setProgress(event);
    });
  }, [backend, kind, active]);

  return active ? progress : null;
}

/**
 * Subscribes to native file drops while `active`; returns whether a drag is
 * currently over the window. `onDrop` is a real effect dependency (not a
 * latest-ref), so callers pass a stable (`useCallback`) function.
 */
export function useFileDrop(active: boolean, onDrop: (paths: string[]) => void): boolean {
  const backend = useBackend();
  const [dragActive, setDragActive] = useState(false);

  useEffect(() => {
    if (!active) return undefined;
    const unsubscribe = backend.onFileDrop((event: FileDropEvent) => {
      if (event.type === "enter") setDragActive(true);
      else if (event.type === "leave") setDragActive(false);
      else if (event.type === "drop") {
        setDragActive(false);
        onDrop(event.paths);
      }
    });
    return () => {
      unsubscribe();
    };
  }, [backend, active, onDrop]);

  return active && dragActive;
}
