import { Cpu, Gauge, Layers, Network, Users } from "lucide-react";
import type { LucideIcon } from "lucide-react";

import { ErrorState } from "@/components/states";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import type { BudgetSnapshot, ScanDiagnostics } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { cn } from "@/lib/utils";

interface MeterProps {
  label: string;
  icon: LucideIcon;
  budget: BudgetSnapshot;
  hint: string;
}

/**
 * One budget as a segmented meter. The segments are the real permits, so a
 * user can see "3 of 8 enumeration workers busy" rather than a percentage.
 */
function Meter({ label, icon: Icon, budget, hint }: MeterProps) {
  const segments = Math.min(budget.capacity, 16);
  const filled = Math.round((budget.inUse / Math.max(1, budget.capacity)) * segments);
  const saturated = budget.available === 0 && budget.capacity > 0;
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <div className="flex items-center justify-between gap-2 text-xs">
        <span className="text-muted-foreground flex items-center gap-1.5 truncate">
          <Icon className="size-3.5 shrink-0" aria-hidden="true" />
          {label}
        </span>
        <span className="shrink-0 font-medium tabular-nums">
          {budget.inUse}
          <span className="text-muted-foreground">/{budget.capacity}</span>
        </span>
      </div>
      <div
        role="meter"
        aria-label={`${label}: ${budget.inUse} of ${budget.capacity} in use`}
        aria-valuenow={budget.inUse}
        aria-valuemin={0}
        aria-valuemax={budget.capacity}
        className="flex gap-0.5"
      >
        {Array.from({ length: segments }, (_, i) => (
          <span
            key={i}
            aria-hidden="true"
            className={cn(
              "h-1.5 flex-1 rounded-full",
              i < filled ? (saturated ? "bg-warning" : "bg-primary") : "bg-muted",
            )}
          />
        ))}
      </div>
      <p className="text-muted-foreground text-[11px]">{hint}</p>
    </div>
  );
}

function Stat({ label, value, title }: { label: string; value: string; title?: string }) {
  return (
    <div className="flex flex-col" title={title}>
      <dt className="text-muted-foreground text-[11px]">{label}</dt>
      <dd className="text-sm font-medium tabular-nums">{value}</dd>
    </div>
  );
}

interface ResourcePanelProps {
  diagnostics?: ScanDiagnostics;
  isPending: boolean;
  error?: unknown;
  onRetry?: () => void;
}

/**
 * Global resource manager (PRD FR-201/FR-1300, PR-4/PR-5): what the machine is
 * spending on scanning right now, why a scan may be queued or running with one
 * worker, and how hard the write pipeline is being pushed.
 */
export function ResourcePanel({ diagnostics, isPending, error, onRetry }: ResourcePanelProps) {
  if (error) {
    return <ErrorState compact error={toAppError(error)} onRetry={onRetry} />;
  }
  if (isPending || !diagnostics) {
    return <Skeleton className="h-36" aria-label="Loading scan resources" />;
  }
  const { resources } = diagnostics;
  const queued = diagnostics.queuedScans;

  return (
    <section
      aria-labelledby="scan-resources"
      data-testid="resource-panel"
      className="bg-card flex flex-col gap-3 rounded-lg border p-3"
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <h3 id="scan-resources" className="text-sm font-semibold">
          Machine resources
        </h3>
        <p className="text-muted-foreground text-xs" role="status">
          {diagnostics.runningScans} running
          {queued > 0 && ` · ${queued} queued`}
          {diagnostics.pausedScans > 0 && ` · ${diagnostics.pausedScans} paused`}
          {" · "}
          {formatCount(Math.round(diagnostics.recordsPerSecond))} objects/s ·{" "}
          {formatBytes(Math.round(diagnostics.bytesPerSecond))}/s
        </p>
      </div>

      <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        <Meter
          label="Scan slots"
          icon={Layers}
          budget={resources.admission}
          hint={
            queued > 0
              ? `${queued} scan${queued === 1 ? "" : "s"} waiting for a slot`
              : `Up to ${resources.maxRegisteredScans} may be queued`
          }
        />
        <Meter
          label="Enumeration workers"
          icon={Cpu}
          budget={resources.metadataWorkers}
          hint={`Max ${resources.maxWorkersPerScan} per scan; one is always reserved for each free slot`}
        />
        <Meter
          label="Network workers"
          icon={Network}
          budget={resources.networkWorkers}
          hint={`SMB targets use at most ${resources.maxWorkersPerNetworkScan} each`}
        />
        <Meter
          label="Owner lookups"
          icon={Users}
          budget={resources.ownerWorkers}
          hint="Separate budget so SID resolution never slows enumeration"
        />
      </div>

      <dl className="grid grid-cols-2 gap-3 border-t pt-2 sm:grid-cols-4">
        <Stat
          label="Batch size"
          value={formatCount(resources.batchSize)}
          title="Records per database transaction"
        />
        <Stat
          label="Queue capacity"
          value={`${resources.queueCapacityBatches} batches`}
          title="Bounded hand-off between scanner and writer"
        />
        <Stat
          label="Peak queue depth"
          value={formatCount(diagnostics.peakQueueDepth)}
          title="Deepest observed occupancy of that queue"
        />
        <Stat
          label="Backpressure waits"
          value={formatCount(diagnostics.backpressureWaits)}
          title="Times a scanner waited for the writer to catch up"
        />
      </dl>
      <p className="text-muted-foreground flex items-center gap-1.5 text-[11px]">
        <Gauge className="size-3.5 shrink-0" aria-hidden="true" />
        Budgets are shared by every scan. Extra scans queue instead of competing, and each running
        scan is guaranteed at least one worker.
      </p>
    </section>
  );
}
