import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";

import { useBackend } from "@/lib/backend";
import type { DuplicateEvent, DuplicateRun, DuplicateRunConfig, PageRequest } from "@/lib/tauri";
import { isActiveDuplicateRun } from "@/lib/tauri";

/** Page sizes. Nothing here ever asks for "all groups" or "all members". */
export const DUPLICATE_LIMITS = {
  groupsPageSize: 50,
  membersPageSize: 100,
  failuresPageSize: 100,
} as const;

/** Refresh cadence while an analysis is running. */
const RUN_POLL_MS = 1_000;

export const duplicateKeys = {
  all: ["duplicates"] as const,
  runs: () => [...duplicateKeys.all, "runs"] as const,
  run: (runId: string) => [...duplicateKeys.all, "run", runId] as const,
  groups: (runId: string, page: PageRequest) =>
    [...duplicateKeys.all, "groups", runId, page] as const,
  members: (runId: string, groupId: number, page: PageRequest) =>
    [...duplicateKeys.all, "members", runId, groupId, page] as const,
  failures: (runId: string, page: PageRequest) =>
    [...duplicateKeys.all, "failures", runId, page] as const,
};

export function useDuplicateRuns() {
  const backend = useBackend();
  return useQuery({
    queryKey: duplicateKeys.runs(),
    queryFn: () => backend.listDuplicateRuns(),
  });
}

/** One run, polled only while it is still working. */
export function useDuplicateRun(runId: string | null) {
  const backend = useBackend();
  return useQuery({
    queryKey: duplicateKeys.run(runId ?? ""),
    queryFn: () => backend.getDuplicateRun(runId ?? ""),
    enabled: runId !== null,
    refetchInterval: (q) =>
      q.state.data && isActiveDuplicateRun(q.state.data) ? RUN_POLL_MS : false,
  });
}

export function useDuplicateGroups(runId: string | null, page: PageRequest, enabled = true) {
  const backend = useBackend();
  return useQuery({
    queryKey: duplicateKeys.groups(runId ?? "", page),
    queryFn: () => backend.getDuplicateGroups({ runId: runId ?? "", page }),
    enabled: enabled && runId !== null,
  });
}

export function useDuplicateGroupFiles(
  runId: string | null,
  groupId: number | null,
  page: PageRequest,
) {
  const backend = useBackend();
  return useQuery({
    queryKey: duplicateKeys.members(runId ?? "", groupId ?? 0, page),
    queryFn: () =>
      backend.getDuplicateGroupFiles({ runId: runId ?? "", groupId: groupId ?? 0, page }),
    enabled: runId !== null && groupId !== null,
  });
}

export function useDuplicateFailures(runId: string | null, page: PageRequest, enabled = true) {
  const backend = useBackend();
  return useQuery({
    queryKey: duplicateKeys.failures(runId ?? "", page),
    queryFn: () => backend.getDuplicateFailures({ runId: runId ?? "", page }),
    enabled: enabled && runId !== null,
  });
}

export function useStartDuplicateRun() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (config: DuplicateRunConfig) => backend.startDuplicateRun({ config }),
    onSuccess: (run) => {
      client.setQueryData(duplicateKeys.run(run.runId), run);
      void client.invalidateQueries({ queryKey: duplicateKeys.runs() });
    },
  });
}

export function useCancelDuplicateRun() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (runId: string) => backend.cancelDuplicateRun(runId),
    onSuccess: () => void client.invalidateQueries({ queryKey: duplicateKeys.all }),
  });
}

/** Deletes the analysis and its results database. Source files are untouched. */
export function useDeleteDuplicateRun() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (runId: string) => backend.deleteDuplicateRun(runId),
    onSuccess: () => void client.invalidateQueries({ queryKey: duplicateKeys.all }),
  });
}

/**
 * Keep cached runs in step with `duplicates://*`. Progress events only patch
 * the cached run; a state change invalidates the run's pages so the finished
 * groups replace whatever was on screen.
 */
export function useDuplicateEvents() {
  const backend = useBackend();
  const client = useQueryClient();
  useEffect(() => {
    const unsubscribe = backend.onDuplicateEvent((event: DuplicateEvent) => {
      client.setQueryData<DuplicateRun>(duplicateKeys.run(event.runId), event.summary);
      if (event.kind === "state") {
        void client.invalidateQueries({ queryKey: duplicateKeys.all });
      }
    });
    return unsubscribe;
  }, [backend, client]);
}
