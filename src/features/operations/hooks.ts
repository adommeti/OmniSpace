import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";

import { useBackend } from "@/lib/backend";
import type { OperationEvent, OperationPlan, OperationRecord, PageRequest } from "@/lib/tauri";
import { isActiveOperation } from "@/lib/tauri";

/** Page sizes. Nothing here ever asks for "all items". */
export const OPERATION_LIMITS = {
  journalSize: 100,
  itemsPageSize: 100,
} as const;

/** Refresh cadence while a batch is running. */
const RUN_POLL_MS = 500;

export const operationKeys = {
  all: ["operations"] as const,
  capabilities: (forPath: string | null) =>
    [...operationKeys.all, "capabilities", forPath] as const,
  journal: () => [...operationKeys.all, "journal"] as const,
  operation: (operationId: string) => [...operationKeys.all, "operation", operationId] as const,
  items: (operationId: string, page: PageRequest) =>
    [...operationKeys.all, "items", operationId, page] as const,
};

/** What this build can offer, so the menu never shows an action that must fail. */
export function useOperationCapabilities(forPath: string | null = null) {
  const backend = useBackend();
  return useQuery({
    queryKey: operationKeys.capabilities(forPath),
    queryFn: () => backend.getOperationCapabilities(forPath ?? undefined),
    staleTime: 5 * 60_000,
  });
}

export function useOperationJournal(limit = OPERATION_LIMITS.journalSize) {
  const backend = useBackend();
  return useQuery({
    queryKey: operationKeys.journal(),
    queryFn: () => backend.listOperations(limit),
  });
}

/** One operation, polled only while it is still working. */
export function useOperation(operationId: string | null) {
  const backend = useBackend();
  return useQuery({
    queryKey: operationKeys.operation(operationId ?? ""),
    queryFn: () => backend.getOperation(operationId ?? ""),
    enabled: operationId !== null,
    refetchInterval: (q) =>
      q.state.data && isActiveOperation(q.state.data.state) ? RUN_POLL_MS : false,
  });
}

export function useOperationItems(operationId: string | null, page: PageRequest, enabled = true) {
  const backend = useBackend();
  return useQuery({
    queryKey: operationKeys.items(operationId ?? "", page),
    queryFn: () => backend.getOperationItems({ operationId: operationId ?? "", page }),
    enabled: enabled && operationId !== null,
  });
}

/** Describes a plan. Touches nothing; safe to call as the user edits options. */
export function usePreviewOperation() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (plan: OperationPlan) => backend.previewOperation(plan),
  });
}

/**
 * Runs a plan the user has already seen and confirmed. Separate from the
 * preview mutation on purpose: a confirmation must map to exactly one call.
 */
export function useExecuteOperation() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (operationId: string) => backend.executeOperation(operationId),
    onSuccess: (record) => {
      client.setQueryData(operationKeys.operation(record.operationId), record);
      void client.invalidateQueries({ queryKey: operationKeys.journal() });
    },
  });
}

export function useCancelOperation() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (operationId: string) => backend.cancelOperation(operationId),
    onSuccess: () => void client.invalidateQueries({ queryKey: operationKeys.all }),
  });
}

/** Removes a journal entry. Never touches a file. */
export function useDeleteOperation() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (operationId: string) => backend.deleteOperation(operationId),
    onSuccess: () => void client.invalidateQueries({ queryKey: operationKeys.all }),
  });
}

/**
 * Keep cached operations in step with `operations://*`. Progress events patch
 * the cached record; a state change also invalidates the scan list, because a
 * finished operation is what makes a scan stale.
 */
export function useOperationEvents() {
  const backend = useBackend();
  const client = useQueryClient();
  useEffect(() => {
    const unsubscribe = backend.onOperationEvent((event: OperationEvent) => {
      client.setQueryData<OperationRecord>(
        operationKeys.operation(event.operation.operationId),
        event.operation,
      );
      if (event.kind === "state") {
        void client.invalidateQueries({ queryKey: operationKeys.all });
        void client.invalidateQueries({ queryKey: ["scans"] });
      }
    });
    return unsubscribe;
  }, [backend, client]);
}
