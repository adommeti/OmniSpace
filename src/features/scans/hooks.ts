import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";

import { useBackend } from "@/lib/backend";
import type { ScanDiagnostics, ScanEvent, ScanSummary, StartScansRequest } from "@/lib/tauri";
import { isActiveScan } from "@/lib/tauri";

import { locationKeys } from "@/features/locations/hooks";

export const scanKeys = {
  all: ["scans"] as const,
  list: () => [...scanKeys.all, "list"] as const,
  detail: (scanId: string) => [...scanKeys.all, "detail", scanId] as const,
  diagnostics: () => [...scanKeys.all, "diagnostics"] as const,
};

/** How often the dashboard refreshes worker budgets while scans are active. */
const DIAGNOSTICS_POLL_MS = 2_000;

export function useScans() {
  const backend = useBackend();
  return useQuery({ queryKey: scanKeys.list(), queryFn: () => backend.listScans() });
}

export function useScan(scanId: string) {
  const backend = useBackend();
  const client = useQueryClient();
  return useQuery({
    queryKey: scanKeys.detail(scanId),
    queryFn: () => backend.getScan(scanId),
    initialData: () =>
      client.getQueryData<ScanSummary[]>(scanKeys.list())?.find((s) => s.scanId === scanId),
    initialDataUpdatedAt: () => client.getQueryState(scanKeys.list())?.dataUpdatedAt,
  });
}

export function partitionScans(scans: readonly ScanSummary[]) {
  const active: ScanSummary[] = [];
  const recent: ScanSummary[] = [];
  for (const scan of scans) (isActiveScan(scan) ? active : recent).push(scan);
  active.sort((a, b) => b.startedAt.localeCompare(a.startedAt));
  recent.sort((a, b) => (b.completedAt ?? b.startedAt).localeCompare(a.completedAt ?? a.startedAt));
  return { active, recent };
}

/**
 * Global resource picture (worker budgets, queue pressure, throughput).
 * Polled only while scans are active — a bounded, fixed-size payload, never a
 * per-node stream.
 */
export function useScanDiagnostics(active: boolean) {
  const backend = useBackend();
  return useQuery<ScanDiagnostics>({
    queryKey: scanKeys.diagnostics(),
    queryFn: () => backend.getScanDiagnostics(),
    refetchInterval: active ? DIAGNOSTICS_POLL_MS : false,
  });
}

export function useStartScans() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (request: StartScansRequest) => backend.startScans(request),
    onSuccess: () => {
      void client.invalidateQueries({ queryKey: scanKeys.list() });
      void client.invalidateQueries({ queryKey: locationKeys.all });
    },
  });
}

/** Cancel with an optimistic `cancelling` flip; the backend event confirms it. */
export function useCancelScan() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (scanId: string) => backend.cancelScan(scanId),
    onMutate: (scanId) => {
      const flip = (s: ScanSummary): ScanSummary =>
        s.scanId === scanId && isActiveScan(s) ? { ...s, state: "cancelling" } : s;
      client.setQueryData<ScanSummary[]>(scanKeys.list(), (prev) => prev?.map(flip));
      client.setQueryData<ScanSummary>(scanKeys.detail(scanId), (prev) => prev && flip(prev));
    },
    onError: () => void client.invalidateQueries({ queryKey: scanKeys.all }),
  });
}

/** Pause/resume share one mutation shape; the state event confirms the change. */
function useLifecycleMutation(action: "pause" | "resume") {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (scanId: string) =>
      action === "pause" ? backend.pauseScan(scanId) : backend.resumeScan(scanId),
    onSuccess: (scan) => {
      client.setQueryData<ScanSummary[]>(scanKeys.list(), (prev) =>
        prev?.map((s) => (s.scanId === scan.scanId ? scan : s)),
      );
      client.setQueryData<ScanSummary>(scanKeys.detail(scan.scanId), scan);
      void client.invalidateQueries({ queryKey: scanKeys.diagnostics() });
    },
    onError: () => void client.invalidateQueries({ queryKey: scanKeys.all }),
  });
}

/** Park an enumerating scan; the backend refuses once it is too late. */
export function usePauseScan() {
  return useLifecycleMutation("pause");
}

export function useResumeScan() {
  return useLifecycleMutation("resume");
}

/**
 * Applies backend scan events straight into the query cache so every screen
 * (Home cards, Scans list, scan detail) updates without refetching. Mount once.
 */
export function useScanEventSync() {
  const backend = useBackend();
  const client = useQueryClient();
  useEffect(() => {
    return backend.onScanEvent((event: ScanEvent) => {
      const { scan } = event;
      client.setQueryData<ScanSummary[]>(scanKeys.list(), (prev) => {
        if (!prev) return prev;
        const idx = prev.findIndex((s) => s.scanId === scan.scanId);
        if (idx === -1) return [...prev, scan];
        const next = [...prev];
        next[idx] = scan;
        return next;
      });
      client.setQueryData<ScanSummary>(scanKeys.detail(scan.scanId), scan);
      if (event.kind === "state") {
        void client.invalidateQueries({ queryKey: scanKeys.diagnostics() });
        if (!isActiveScan(scan)) {
          void client.invalidateQueries({ queryKey: locationKeys.all });
        }
      }
    });
  }, [backend, client]);
}
