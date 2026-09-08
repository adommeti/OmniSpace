import { X } from "lucide-react";

import { MetricCard } from "@/components/metric-card";
import { ProgressRow } from "@/components/progress-row";
import { Button } from "@/components/ui/button";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import type { AppError, OperationRecord } from "@/lib/tauri";
import { OPERATION_LABELS, isActiveOperation } from "@/lib/tauri";

import { OperationStateBadge } from "./OperationStateBadge";

interface OperationProgressCardProps {
  operation: OperationRecord;
  onCancel?: (operationId: string) => void;
  cancelPending?: boolean;
  cancelError?: AppError | null;
}

/** Live view of one batch: what it is doing and what it has decided so far. */
export function OperationProgressCard({
  operation,
  onCancel,
  cancelPending = false,
  cancelError = null,
}: OperationProgressCardProps) {
  const active = isActiveOperation(operation.state);
  const percent =
    operation.totalItems > 0
      ? Math.min(100, Math.round((operation.processedItems / operation.totalItems) * 100))
      : null;

  return (
    <section
      aria-label={`${OPERATION_LABELS[operation.kind.kind]} progress`}
      className="bg-card flex flex-col gap-3 rounded-lg border p-4"
    >
      <div className="flex flex-wrap items-center gap-2">
        <h3 className="text-sm font-semibold">{OPERATION_LABELS[operation.kind.kind]}</h3>
        <OperationStateBadge state={operation.state} />
        <span className="text-muted-foreground min-w-0 flex-1 truncate text-xs">
          {operation.sourceSummary}
        </span>
        {active && onCancel && (
          <Button
            variant="outline"
            size="sm"
            className="h-7"
            disabled={cancelPending}
            onClick={() => onCancel(operation.operationId)}
          >
            <X aria-hidden="true" /> Stop
          </Button>
        )}
      </div>

      {cancelError && (
        <p role="alert" className="text-destructive text-xs">
          {cancelError.message}
        </p>
      )}

      <ProgressRow
        label={`${OPERATION_LABELS[operation.kind.kind]} progress`}
        value={percent}
        caption={`${formatCount(operation.processedItems)} of ${formatCount(operation.totalItems)} items`}
        detail={`${formatBytes(operation.bytesDone)} of ${formatBytes(operation.totalBytes)}`}
        tone={operation.failed > 0 ? "warning" : "default"}
      />

      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        <MetricCard label="Done" value={formatCount(operation.succeeded)} />
        <MetricCard
          label="Skipped"
          value={formatCount(operation.skipped)}
          hint="Changed, missing or already there"
        />
        <MetricCard label="Failed" value={formatCount(operation.failed)} />
        <MetricCard label="Moved" value={formatBytes(operation.bytesDone)} />
      </div>
    </section>
  );
}
