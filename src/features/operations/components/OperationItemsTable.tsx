import { useState } from "react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import { toAppError } from "@/lib/tauri";

import { OPERATION_LIMITS, useOperationItems } from "../hooks";
import { ItemOutcomeBadge } from "./OperationStateBadge";

/** Why an item was not acted on, in the words the user needs. */
const ISSUE_LABEL: Record<string, string> = {
  missing: "Already gone",
  changed: "Changed since the scan",
  replaced: "A different object now has this path",
  inaccessible: "Could not be opened",
  collision: "Name already taken",
  unsupported: "Not supported here",
  failedIo: "The filesystem refused it",
  copiedNotRemoved: "Copied, but the original could not be removed — both exist",
  cancelled: "Cancelled before it was reached",
};

/** One page of an operation's items. Never loads a whole batch. */
export function OperationItemsTable({ operationId }: { operationId: string }) {
  const [pageIndex, setPageIndex] = useState(0);
  const limit = OPERATION_LIMITS.itemsPageSize;
  const page = useOperationItems(operationId, { offset: pageIndex * limit, limit });

  if (page.isPending) return <Skeleton className="h-24 w-full" />;
  if (page.isError) {
    return <ErrorState error={toAppError(page.error)} onRetry={() => void page.refetch()} />;
  }

  const items = page.data?.items ?? [];
  const total = page.data?.total ?? items.length;
  const hasNext = (pageIndex + 1) * limit < total;

  return (
    <div className="flex flex-col gap-2">
      <div className="overflow-x-auto rounded-md border">
        <table className="w-full min-w-[40rem] text-xs">
          <caption className="sr-only">Items in this operation</caption>
          <thead className="bg-muted/50 text-muted-foreground">
            <tr>
              <th scope="col" className="px-2 py-1.5 text-left font-medium">
                Source
              </th>
              <th scope="col" className="px-2 py-1.5 text-left font-medium">
                Destination
              </th>
              <th scope="col" className="px-2 py-1.5 text-right font-medium">
                Size
              </th>
              <th scope="col" className="px-2 py-1.5 text-left font-medium">
                Outcome
              </th>
              <th scope="col" className="px-2 py-1.5 text-left font-medium">
                Detail
              </th>
            </tr>
          </thead>
          <tbody className="divide-y">
            {items.map((item) => (
              <tr key={item.itemId}>
                <td className="max-w-[16rem] truncate px-2 py-1" title={item.sourcePath}>
                  {item.sourcePath}
                </td>
                <td
                  className="text-muted-foreground max-w-[16rem] truncate px-2 py-1"
                  title={item.destinationPath ?? undefined}
                >
                  {item.destinationPath ?? "—"}
                </td>
                <td className="px-2 py-1 text-right tabular-nums">{formatBytes(item.size)}</td>
                <td className="px-2 py-1">
                  <ItemOutcomeBadge outcome={item.outcome} />
                </td>
                <td className="text-muted-foreground px-2 py-1" title={item.message}>
                  {item.issue ? (ISSUE_LABEL[item.issue] ?? item.issue) : ""}
                  {item.osCode != null && ` (code ${item.osCode})`}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="text-muted-foreground flex items-center gap-2 text-xs">
        <span>
          {formatCount(pageIndex * limit + items.length)} of {formatCount(total)}
        </span>
        <Button
          variant="outline"
          size="sm"
          className="ml-auto h-7"
          disabled={pageIndex === 0}
          onClick={() => setPageIndex((p) => Math.max(0, p - 1))}
        >
          Previous
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={!hasNext}
          onClick={() => setPageIndex((p) => p + 1)}
        >
          Next
        </Button>
      </div>
    </div>
  );
}
