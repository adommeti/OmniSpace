import { ChevronLeft, ChevronRight, Copy } from "lucide-react";
import { useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { ElevationPanel } from "@/features/elevation";
import { formatCount } from "@/lib/formatting/number";
import { toAppError } from "@/lib/tauri";

import { LIMITS, useScanErrors } from "../hooks";
import { useWorkspace } from "../workspace-context";

/** Scan error list (UX_SPEC §6): paged `get_scan_errors`, never the whole table. */
export function ErrorsView() {
  const { scan, setScope } = useWorkspace();
  const [page, setPage] = useState(0);
  const errors = useScanErrors(scan.scanId, {
    offset: page * LIMITS.errorsPage,
    limit: LIMITS.errorsPage,
  });

  if (errors.isPending) {
    return (
      <div className="flex flex-col gap-1.5" aria-busy="true">
        {Array.from({ length: 6 }, (_, i) => (
          <Skeleton key={i} className="h-8" />
        ))}
      </div>
    );
  }
  if (errors.isError) {
    return (
      <ErrorState
        error={toAppError(errors.error)}
        title="Error list unavailable"
        onRetry={() => void errors.refetch()}
      />
    );
  }
  const data = errors.data;
  const total = data.total ?? null;
  const pageCount = total === null ? null : Math.max(1, Math.ceil(total / LIMITS.errorsPage));
  if (data.items.length === 0 && page === 0) {
    return (
      <EmptyState
        title={data.partial ? "No errors so far" : "No errors recorded"}
        description="Inaccessible folders and metadata failures are listed here as they are found; nothing is skipped silently."
      />
    );
  }

  return (
    <div className="flex flex-col gap-2">
      {/*
        Elevation is offered where the denial is visible, and nowhere else: the
        errors list is the one place the user already knows a folder could not
        be read (ADR-015 decision 6 — one prompt, one root, one thing to
        authorise). It renders after the empty-state return above, so a scan
        with nothing denied is never invited to elevate.
      */}
      <ElevationPanel scanId={scan.scanId} root={scan.displayPath} />
      <p className="text-muted-foreground text-xs" aria-live="polite">
        {total === null ? formatCount(data.items.length) : formatCount(total)} errors
        {data.partial && " so far (scan still running)"}. Errors are preserved with the scan; a node
        error means that folder was not enumerated.
      </p>
      <div className="overflow-x-auto rounded-lg border">
        <table className="w-full min-w-[48rem] text-xs">
          <thead className="bg-muted/50 text-muted-foreground text-left text-[11px] tracking-wide uppercase">
            <tr>
              <th scope="col" className="px-2 py-1.5 font-medium">
                Phase
              </th>
              <th scope="col" className="px-2 py-1.5 font-medium">
                Win32
              </th>
              <th scope="col" className="px-2 py-1.5 font-medium">
                Message
              </th>
              <th scope="col" className="px-2 py-1.5 font-medium">
                Path
              </th>
              <th scope="col" className="px-2 py-1.5">
                <span className="sr-only">Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {data.items.map((e) => (
              <tr key={e.errorId} className="hover:bg-accent/40 border-t align-top">
                <td className="px-2 py-1.5 whitespace-nowrap">{e.phase}</td>
                <td className="px-2 py-1.5 tabular-nums">{e.osCode ?? "—"}</td>
                <td className="max-w-[24rem] px-2 py-1.5">{e.message}</td>
                <td className="max-w-[28rem] px-2 py-1.5">
                  <span className="block truncate font-mono text-[11px]" title={e.path}>
                    {e.path}
                  </span>
                </td>
                <td className="px-2 py-1 text-right whitespace-nowrap">
                  {e.nodeId !== null && (
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-7"
                      onClick={() => setScope(e.nodeId)}
                    >
                      Open
                    </Button>
                  )}
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-7"
                    aria-label={`Copy path ${e.path}`}
                    onClick={() => void navigator.clipboard?.writeText(e.path)}
                  >
                    <Copy aria-hidden="true" />
                  </Button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {(page > 0 ||
        (pageCount !== null ? page + 1 < pageCount : data.items.length === LIMITS.errorsPage)) && (
        <div className="flex items-center justify-end gap-1 text-xs">
          <Button
            variant="outline"
            size="sm"
            className="h-8"
            disabled={page === 0}
            onClick={() => setPage((p) => p - 1)}
          >
            <ChevronLeft aria-hidden="true" /> Prev
          </Button>
          <span className="text-muted-foreground min-w-[6rem] text-center tabular-nums">
            Page {page + 1}
            {pageCount !== null && ` of ${pageCount}`}
          </span>
          <Button
            variant="outline"
            size="sm"
            className="h-8"
            disabled={
              pageCount !== null ? page + 1 >= pageCount : data.items.length < LIMITS.errorsPage
            }
            onClick={() => setPage((p) => p + 1)}
          >
            Next <ChevronRight aria-hidden="true" />
          </Button>
        </div>
      )}
    </div>
  );
}
