import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useState } from "react";

import { useBackend } from "@/lib/backend";
import type { ElevationTask } from "@/lib/tauri";
import { MAX_DENIED_PATHS, isActiveElevationTask } from "@/lib/tauri";

/** Bounds. Nothing here ever asks for every denied path. */
export const ELEVATION_LIMITS = {
  /** How many denied paths are fetched, clamped by the DTO's own ceiling. */
  request: MAX_DENIED_PATHS,
  /** How many are listed before the remainder is summarised as a count. */
  display: 25,
} as const;

export const elevationKeys = {
  all: ["elevation"] as const,
  capabilities: () => [...elevationKeys.all, "capabilities"] as const,
  deniedPaths: (scanId: string, limit: number) =>
    [...elevationKeys.all, "deniedPaths", scanId, limit] as const,
};

/**
 * What this build can offer. Cached for the session: whether the platform has
 * an elevation path, and whether the helper is signed, cannot change while the
 * app is running.
 */
export function useElevationCapabilities() {
  const backend = useBackend();
  return useQuery({
    queryKey: elevationKeys.capabilities(),
    queryFn: () => backend.getElevationCapabilities(),
    staleTime: Infinity,
  });
}

/** The paths a scan could not read, so the UI can say what elevation would recover. */
export function useDeniedPaths(scanId: string | null, limit = ELEVATION_LIMITS.request) {
  const backend = useBackend();
  const bounded = Math.min(limit, MAX_DENIED_PATHS);
  return useQuery({
    queryKey: elevationKeys.deniedPaths(scanId ?? "", bounded),
    queryFn: () => backend.getDeniedPaths({ scanId: scanId ?? "", limit: bounded }),
    enabled: scanId !== null,
  });
}

/**
 * Requests one elevated scan of one folder. Deliberately a mutation with no
 * retry: every call is one Windows prompt, and a silent retry would be a
 * second prompt the user did not ask for.
 *
 * A declined prompt resolves — it does not reject. Callers read `state`.
 */
export function useStartElevatedScan() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (args: { scanId: string; root: string }) => backend.startElevatedScan(args),
    retry: false,
  });
}

export function useCancelElevatedTask() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (taskId: string) => backend.cancelElevatedTask({ taskId }),
  });
}

/**
 * Follows one elevated task on `elevation://state`. `seed` is the task the
 * start call returned, so the caller shows a state immediately rather than
 * waiting for the first event; later events for the same task replace it.
 *
 * When the task finishes, the scan's denied paths and its summary are stale —
 * an elevated read is exactly the thing that changes them — so both are
 * invalidated once.
 */
export function useElevationTask(seed: ElevationTask | null): ElevationTask | null {
  const backend = useBackend();
  const client = useQueryClient();
  const [task, setTask] = useState<ElevationTask | null>(seed);
  const [appliedSeed, setAppliedSeed] = useState<ElevationTask | null>(seed);
  const seedTaskId = seed?.taskId ?? null;

  // Adjusted during render rather than in an effect: a new seed means the
  // caller started (or cancelled) a task, and the old task's state must not
  // survive one paint into the new one.
  if (seed !== appliedSeed) {
    setAppliedSeed(seed);
    setTask(seed);
  }

  useEffect(() => {
    if (seedTaskId === null) return undefined;
    return backend.onElevationEvent((event) => {
      if (event.taskId !== seedTaskId) return;
      setTask(event);
      if (event.state === "completed") {
        void client.invalidateQueries({ queryKey: elevationKeys.all });
        void client.invalidateQueries({ queryKey: ["scans"] });
      }
    });
  }, [backend, client, seedTaskId]);

  return task;
}

/** True while the task still needs the user's screen: prompt up, or helper walking. */
export function isElevationBusy(task: ElevationTask | null): boolean {
  return task !== null && isActiveElevationTask(task.state);
}
