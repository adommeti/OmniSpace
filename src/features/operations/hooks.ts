import type { QueryClient } from "@tanstack/react-query";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect, useSyncExternalStore } from "react";

import { useBackend } from "@/lib/backend";
import type {
  DestinationPickKind,
  OperationEvent,
  OperationItemRef,
  OperationKindId,
  OperationPlan,
  OperationRecord,
  PageRequest,
} from "@/lib/tauri";
import { isActiveOperation } from "@/lib/tauri";

/** Page sizes. Nothing here ever asks for "all items". */
export const OPERATION_LIMITS = {
  journalSize: 100,
  itemsPageSize: 100,
} as const;

/**
 * Backstop refresh while a batch is running.
 *
 * Not the primary path. `useOperationEvents` is mounted at the app root and
 * writes each `operations://*` event straight into this query's cache entry,
 * and the backend emits those on a 250ms throttle — so polling was fetching,
 * twice a second, exactly what the event had just delivered, taking the
 * catalog mutex in `OperationManager::get` each time against the running
 * batch's own journal writes.
 *
 * It is not removed outright because the poll is also what recovers a dropped
 * subscription, and a batch whose progress silently freezes is a worse failure
 * than a redundant call. Fifteen seconds keeps that recovery while cutting the
 * traffic thirtyfold.
 */
const RUN_BACKSTOP_POLL_MS = 15_000;

export const operationKeys = {
  all: ["operations"] as const,
  capabilities: (forPath: string | null) =>
    [...operationKeys.all, "capabilities", forPath] as const,
  journal: () => [...operationKeys.all, "journal"] as const,
  operation: (operationId: string) => [...operationKeys.all, "operation", operationId] as const,
  items: (operationId: string, page: PageRequest) =>
    [...operationKeys.all, "items", operationId, page] as const,
};

/** What `useLastStartedOperation` broadcasts; not a server-shaped record. */
export interface StartedOperation {
  operationId: string;
  kind: OperationKindId;
}

/**
 * Backing store for `useLastStartedOperation`, deliberately outside
 * TanStack Query's own cache. It first lived as a query under
 * `operationKeys.all`, but `useOperationEvents`'s state-change handler calls
 * `invalidateQueries({ queryKey: operationKeys.all })` on every finish —
 * which triggered this query's (dummy) `queryFn` and wiped the just-started
 * announcement back to `null` the instant the batch completed. Keying it off
 * the `QueryClient` instance in a `WeakMap` gives it the same per-app/per-test
 * isolation a query would have, without going anywhere near invalidation.
 */
const lastStartedStore = new WeakMap<
  QueryClient,
  { value: StartedOperation | null; listeners: Set<() => void> }
>();

function lastStartedEntry(client: QueryClient) {
  let entry = lastStartedStore.get(client);
  if (!entry) {
    entry = { value: null, listeners: new Set() };
    lastStartedStore.set(client, entry);
  }
  return entry;
}

function setLastStarted(client: QueryClient, value: StartedOperation): void {
  const entry = lastStartedEntry(client);
  entry.value = value;
  for (const listener of entry.listeners) listener();
}

/** What this build can offer, so the menu never shows an action that must fail. */
export function useOperationCapabilities(forPath: string | null = null) {
  const backend = useBackend();
  return useQuery({
    queryKey: operationKeys.capabilities(forPath),
    queryFn: () => backend.getOperationCapabilities(forPath ?? undefined),
    staleTime: 5 * 60_000,
  });
}

/** One quarantine root per share in the selection. Read-only; nothing is planned. */
export function useResolveQuarantineRoots() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (items: OperationItemRef[]) => backend.resolveQuarantineRoots(items),
  });
}

/** Native destination picker. Resolves `null` when the user dismisses the dialog. */
export function usePickDestination() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (args: { kind: DestinationPickKind; startIn: string | null }) =>
      backend.pickDestination(args.kind, args.startIn),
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
      q.state.data && isActiveOperation(q.state.data.state) ? RUN_BACKSTOP_POLL_MS : false,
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
 * Releases a preview the user dismissed without confirming.
 *
 * Fire-and-forget by design: the preview it names is already gone from the
 * user's screen, so there is nothing a failure here could ask them to do, and
 * the backend keeps a TTL that reclaims it anyway. What this buys is the
 * common case -- an abandoned confirmation stops holding up to
 * `MAX_ITEMS_PER_OPERATION` resolved items the moment the dialog closes,
 * rather than for the next thirty minutes.
 */
export function useDiscardOperationPreview() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (operationId: string) => backend.discardOperationPreview(operationId),
  });
}

/**
 * Runs a plan the user has already seen and confirmed. Separate from the
 * preview mutation on purpose: a confirmation must map to exactly one call.
 *
 * Also records the batch as the "last started" operation, so a
 * route-independent announcement can name it — see `useLastStartedOperation`.
 * Every confirm path runs through this one hook, so nothing that starts a
 * batch can silently skip the announcement.
 */
export function useExecuteOperation() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (operationId: string) => backend.executeOperation(operationId),
    onSuccess: (record) => {
      client.setQueryData(operationKeys.operation(record.operationId), record);
      setLastStarted(client, { operationId: record.operationId, kind: record.kind.kind });
      void client.invalidateQueries({ queryKey: operationKeys.journal() });
    },
  });
}

/**
 * The operation a confirm dialog most recently started, so an announcement
 * mounted anywhere can read it. Combined with `useOperation`, which reads the
 * record `useOperationEvents` keeps patched, this is how a route-independent
 * "it started" toast can show live progress even while the component that
 * confirmed the batch has since unmounted.
 */
export function useLastStartedOperation(): StartedOperation | null {
  const client = useQueryClient();
  return useSyncExternalStore(
    (onStoreChange) => {
      const entry = lastStartedEntry(client);
      entry.listeners.add(onStoreChange);
      return () => entry.listeners.delete(onStoreChange);
    },
    () => lastStartedEntry(client).value,
  );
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
