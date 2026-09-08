import { RefreshCw } from "lucide-react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { isActiveOperation, toAppError } from "@/lib/tauri";

import { OperationJournal } from "./components/OperationJournal";
import { OperationProgressCard } from "./components/OperationProgressCard";
import {
  useCancelOperation,
  useDeleteOperation,
  useOperationCapabilities,
  useOperationJournal,
} from "./hooks";

/**
 * The operations surface: whatever is running now, and everything that has run
 * (PRD FR-906). Operations themselves are started from a selection in the scan
 * workspace — this page never initiates one, so there is no path from here to
 * a mutation the user did not select.
 *
 * `useOperationEvents()` is mounted once at the app root (`AppProviders`), not
 * here — progress must keep updating even when this page isn't the active
 * route. Mounting it again here would just be a second, redundant
 * subscription onto the same query cache.
 */
export function OperationsPage() {
  const journal = useOperationJournal();
  const capabilities = useOperationCapabilities();
  const cancel = useCancelOperation();
  const remove = useDeleteOperation();

  const operations = journal.data ?? [];
  const active = operations.filter((o) => isActiveOperation(o.state));

  return (
    <div className="flex flex-col gap-4 p-4">
      <header className="flex flex-wrap items-center gap-3">
        <div className="min-w-0">
          <h2 className="text-lg font-semibold">Operations</h2>
          <p className="text-muted-foreground text-sm">
            Copy, move, rename, archive, recycle, quarantine and permanent delete. Every batch is
            previewed, revalidated against the disk before it runs, and recorded here.
          </p>
        </div>
        <Button
          variant="outline"
          size="sm"
          className="ml-auto h-7"
          disabled={journal.isFetching}
          onClick={() => void journal.refetch()}
        >
          <RefreshCw aria-hidden="true" /> Refresh
        </Button>
      </header>

      {capabilities.data && !capabilities.data.recycleBin && (
        <p className="text-muted-foreground rounded-md border px-3 py-2 text-sm" role="note">
          This platform has no Recycle Bin OmniSpace can use, so that option is not offered.
          Quarantine and permanent delete are separate, explicit choices.
        </p>
      )}

      {active.length > 0 && (
        <div className="flex flex-col gap-3">
          {active.map((operation) => (
            <OperationProgressCard
              key={operation.operationId}
              operation={operation}
              cancelPending={cancel.isPending}
              onCancel={(id) => cancel.mutate(id)}
              cancelError={
                cancel.isError && cancel.variables === operation.operationId
                  ? toAppError(cancel.error)
                  : null
              }
            />
          ))}
        </div>
      )}

      {journal.isPending ? (
        <Skeleton className="h-40 w-full" />
      ) : journal.isError ? (
        <ErrorState error={toAppError(journal.error)} onRetry={() => void journal.refetch()} />
      ) : (
        <OperationJournal
          operations={operations}
          deletePending={remove.isPending}
          onDelete={(id) => remove.mutate(id)}
          deleteError={
            remove.isError && remove.variables !== undefined
              ? { operationId: remove.variables, error: toAppError(remove.error) }
              : null
          }
        />
      )}
    </div>
  );
}
