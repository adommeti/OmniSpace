import { ShieldAlert } from "lucide-react";
import { useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { formatCount } from "@/lib/formatting/number";
import type { DuplicateFailureKind, PageRequest } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import { DUPLICATE_LIMITS, useDuplicateFailures } from "../hooks";

const KIND_LABELS: Record<DuplicateFailureKind, string> = {
  inaccessible: "Access denied",
  missing: "No longer present",
  changed: "Changed since the scan",
  readError: "Read failed",
  verifyMismatch: "Bytes differed on verification",
};

/**
 * Candidates that never reached a group. Coverage gaps are shown, not hidden:
 * a file nobody could read is not a file that has no duplicates.
 */
export function FailuresView({ runId, ready }: { runId: string; ready: boolean }) {
  const [pageIndex, setPageIndex] = useState(0);
  const page: PageRequest = {
    offset: pageIndex * DUPLICATE_LIMITS.failuresPageSize,
    limit: DUPLICATE_LIMITS.failuresPageSize,
  };
  const failures = useDuplicateFailures(runId, page, ready);

  if (!ready) return null;
  if (failures.isPending) return <Skeleton className="h-24" />;
  if (failures.isError) {
    return (
      <ErrorState
        compact
        error={toAppError(failures.error)}
        title="Could not load skipped candidates"
        onRetry={() => void failures.refetch()}
      />
    );
  }

  const items = failures.data?.items ?? [];
  const total = failures.data?.total ?? items.length;
  if (items.length === 0) {
    return (
      <EmptyState
        compact
        icon={ShieldAlert}
        title="Every candidate was read"
        description="No file was skipped, so the groups above cover the whole selection."
      />
    );
  }
  const pageCount = Math.max(1, Math.ceil(total / DUPLICATE_LIMITS.failuresPageSize));

  return (
    <section aria-labelledby="dup-failures" className="flex flex-col gap-2">
      <h3 id="dup-failures" className="text-sm font-semibold">
        Skipped candidates{" "}
        <span className="text-muted-foreground font-normal">{formatCount(total)}</span>
      </h3>
      <p className="text-muted-foreground text-xs">
        These files could not be compared, so they are absent from every group above.
      </p>
      <div className="overflow-x-auto rounded-lg border">
        <table className="w-full min-w-[36rem] text-xs">
          <thead className="text-muted-foreground">
            <tr className="text-left">
              <th scope="col" className="px-3 py-1.5 font-medium">
                Path
              </th>
              <th scope="col" className="px-3 py-1.5 font-medium">
                Reason
              </th>
              <th scope="col" className="px-3 py-1.5 font-medium">
                Detail
              </th>
            </tr>
          </thead>
          <tbody>
            {items.map((failure, index) => (
              <tr key={`${failure.scanId}-${failure.nodeId ?? index}`} className="border-t">
                <td className="max-w-0 px-3 py-1.5">
                  <span className="block truncate font-mono" title={failure.displayPath}>
                    {failure.displayPath}
                  </span>
                </td>
                <td className="px-3 py-1.5 whitespace-nowrap">{KIND_LABELS[failure.kind]}</td>
                <td className="text-muted-foreground max-w-0 px-3 py-1.5">
                  <span className="block truncate" title={failure.message}>
                    {failure.message}
                    {failure.osCode != null && ` (code ${failure.osCode})`}
                  </span>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {pageCount > 1 && (
        <div className="flex items-center justify-end gap-1">
          <Button
            variant="outline"
            size="sm"
            className="h-7"
            disabled={pageIndex === 0}
            onClick={() => setPageIndex((i) => Math.max(0, i - 1))}
          >
            Prev
          </Button>
          <span className="text-muted-foreground min-w-[6rem] text-center text-xs tabular-nums">
            {formatCount(pageIndex + 1)} / {formatCount(pageCount)}
          </span>
          <Button
            variant="outline"
            size="sm"
            className="h-7"
            disabled={pageIndex + 1 >= pageCount}
            onClick={() => setPageIndex((i) => i + 1)}
          >
            Next
          </Button>
        </div>
      )}
    </section>
  );
}
