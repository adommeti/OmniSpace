import { ChevronDown, ChevronRight, Trash2 } from "lucide-react";
import { Fragment, useState } from "react";

import { EmptyState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatDateTime } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import type { AppError, OperationRecord } from "@/lib/tauri";
import { OPERATION_LABELS, isActiveOperation } from "@/lib/tauri";

import { OperationItemsTable } from "./OperationItemsTable";
import { OperationStateBadge } from "./OperationStateBadge";

interface OperationJournalProps {
  operations: readonly OperationRecord[];
  onDelete?: (operationId: string) => void;
  deletePending?: boolean;
  deleteError?: { operationId: string; error: AppError } | null;
}

/**
 * The journal (PRD FR-906): what ran, when, against what, and what each item
 * did. Rows expand into their items rather than loading every item up front.
 */
export function OperationJournal({
  operations,
  onDelete,
  deletePending = false,
  deleteError = null,
}: OperationJournalProps) {
  const [expanded, setExpanded] = useState<string | null>(null);

  if (operations.length === 0) {
    return (
      <EmptyState
        title="No file operations yet"
        description="Copy, move, rename, archive and delete are started from a selection in the scan workspace. Everything you run is recorded here."
      />
    );
  }

  return (
    <div className="overflow-x-auto rounded-lg border">
      <table className="w-full min-w-[48rem] text-sm">
        <caption className="sr-only">File operation journal</caption>
        <thead className="bg-muted/50 text-muted-foreground text-xs">
          <tr>
            <th scope="col" className="w-8" />
            <th scope="col" className="px-3 py-2 text-left font-medium">
              Operation
            </th>
            <th scope="col" className="px-3 py-2 text-left font-medium">
              Source
            </th>
            <th scope="col" className="px-3 py-2 text-right font-medium">
              Items
            </th>
            <th scope="col" className="px-3 py-2 text-right font-medium">
              Size
            </th>
            <th scope="col" className="px-3 py-2 text-left font-medium">
              Started
            </th>
            <th scope="col" className="px-3 py-2 text-left font-medium">
              Result
            </th>
            <th scope="col" className="w-10" />
          </tr>
        </thead>
        <tbody className="divide-y">
          {operations.map((operation) => {
            const open = expanded === operation.operationId;
            return (
              <Fragment key={operation.operationId}>
                <tr className="hover:bg-accent/40">
                  <td className="px-1">
                    <Button
                      variant="ghost"
                      size="icon"
                      className="size-7"
                      aria-expanded={open}
                      aria-label={`${open ? "Hide" : "Show"} items for ${OPERATION_LABELS[operation.kind.kind]}`}
                      onClick={() => setExpanded(open ? null : operation.operationId)}
                    >
                      {open ? (
                        <ChevronDown aria-hidden="true" />
                      ) : (
                        <ChevronRight aria-hidden="true" />
                      )}
                    </Button>
                  </td>
                  <td className="px-3 py-2 font-medium">{OPERATION_LABELS[operation.kind.kind]}</td>
                  <td className="max-w-[18rem] truncate px-3 py-2" title={operation.sourceSummary}>
                    {operation.sourceSummary}
                  </td>
                  <td className="px-3 py-2 text-right tabular-nums">
                    {formatCount(operation.totalItems)}
                  </td>
                  <td className="px-3 py-2 text-right tabular-nums">
                    {formatBytes(operation.totalBytes)}
                  </td>
                  <td className="px-3 py-2">
                    {formatDateTime(new Date(operation.startedAt).toISOString())}
                  </td>
                  <td className="px-3 py-2">
                    <div className="flex flex-wrap items-center gap-2">
                      <OperationStateBadge state={operation.state} />
                      <span className="text-muted-foreground text-xs tabular-nums">
                        {formatCount(operation.succeeded)} done
                        {operation.skipped > 0 && ` · ${formatCount(operation.skipped)} skipped`}
                        {operation.failed > 0 && ` · ${formatCount(operation.failed)} failed`}
                      </span>
                    </div>
                  </td>
                  <td className="px-1">
                    {onDelete && !isActiveOperation(operation.state) && (
                      <Button
                        variant="ghost"
                        size="icon"
                        className="size-7"
                        disabled={deletePending}
                        aria-label={`Remove journal entry for ${OPERATION_LABELS[operation.kind.kind]}`}
                        onClick={() => onDelete(operation.operationId)}
                      >
                        <Trash2 aria-hidden="true" />
                      </Button>
                    )}
                  </td>
                </tr>
                {deleteError?.operationId === operation.operationId && (
                  <tr>
                    <td colSpan={8} className="px-3 py-2">
                      <p role="alert" className="text-destructive text-xs">
                        {deleteError.error.message}
                      </p>
                    </td>
                  </tr>
                )}
                {open && (
                  <tr>
                    <td colSpan={8} className="bg-muted/30 px-3 py-3">
                      <OperationItemsTable operationId={operation.operationId} />
                    </td>
                  </tr>
                )}
              </Fragment>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
