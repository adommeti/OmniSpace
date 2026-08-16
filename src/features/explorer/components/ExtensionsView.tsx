import { useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount, formatPercent } from "@/lib/formatting/number";
import { toAppError } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { LIMITS, useExtensionBreakdown, useScopeSummary } from "../hooks";
import { formatSize, rollupSize, sizeValue, summarySize } from "../size";
import { useWorkspace } from "../workspace-context";
import { BarList } from "./BarList";

type Metric = "bytes" | "count";

/** Top extensions by capacity/count with drill-through (UX_SPEC §9). One bounded request. */
export function ExtensionsView({
  limit = LIMITS.extensions,
  compact = false,
}: {
  limit?: number;
  compact?: boolean;
}) {
  const { scan, state, drillToFiles } = useWorkspace();
  const [metric, setMetric] = useState<Metric>("bytes");
  const breakdown = useExtensionBreakdown(scan.scanId, state.scopeId, limit);
  const summary = useScopeSummary(scan.scanId, state.scopeId);

  if (breakdown.isPending) {
    return (
      <div className="flex flex-col gap-1.5" aria-busy="true">
        {Array.from({ length: compact ? 5 : 10 }, (_, i) => (
          <Skeleton key={i} className="h-7" />
        ))}
      </div>
    );
  }
  if (breakdown.isError) {
    return (
      <ErrorState
        compact={compact}
        error={toAppError(breakdown.error)}
        title="Extension breakdown unavailable"
        onRetry={() => void breakdown.refetch()}
      />
    );
  }
  const items = breakdown.data.items;
  if (items.length === 0) {
    return <EmptyState compact={compact} title="No files in this scope" />;
  }
  const scopeBytes = summary.data ? sizeValue(summarySize(summary.data, state.sizeMode)) : 0;
  const scopeFiles = summary.data?.fileCount ?? 0;
  const shownBytes = items.reduce((a, i) => a + sizeValue(rollupSize(i, state.sizeMode)), 0);
  const shownFiles = items.reduce((a, i) => a + i.fileCount, 0);
  const selected = state.filter.extensions ?? [];

  const list = items.map((item, index) => {
    const size = rollupSize(item, state.sizeMode);
    const value = metric === "bytes" ? sizeValue(size) : item.fileCount;
    const label = item.extension === null ? "(no extension)" : `.${item.extension}`;
    const key = item.extension ?? "";
    const share =
      metric === "bytes"
        ? scopeBytes > 0
          ? sizeValue(size) / scopeBytes
          : 0
        : scopeFiles > 0
          ? item.fileCount / scopeFiles
          : 0;
    return {
      key: `${index}-${key}`,
      label: (
        <span className="flex items-baseline gap-2">
          <span className="font-medium">{label}</span>
          <span className="text-muted-foreground text-[11px]">
            {formatCount(item.fileCount)} files · avg{" "}
            {formatBytes(item.fileCount > 0 ? Math.round(item.logicalBytes / item.fileCount) : 0)}
          </span>
        </span>
      ),
      name: `${label}: ${formatSize(size)}, ${formatCount(item.fileCount)} files`,
      value,
      valueLabel: metric === "bytes" ? formatSize(size) : formatCount(item.fileCount),
      detail: share > 0 ? formatPercent(share, 1) : undefined,
      selected: selected.includes(key),
      onSelect: () => drillToFiles({ extensions: [key], objectTypes: ["file"] }),
    };
  });

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <p className="text-muted-foreground">
          Top {formatCount(items.length)} extensions cover {formatBytes(shownBytes)} of{" "}
          {formatBytes(scopeBytes)} ({formatCount(shownFiles)} files).
          {breakdown.data.partial && " Provisional — scan still running."} Click a row to list its
          files.
        </p>
        {!compact && (
          <div
            role="radiogroup"
            aria-label="Rank by"
            className="bg-muted inline-flex h-7 rounded-md p-0.5"
          >
            {(["bytes", "count"] as const).map((m) => (
              <button
                key={m}
                type="button"
                role="radio"
                aria-checked={metric === m}
                onClick={() => setMetric(m)}
                className={cn(
                  "h-6 rounded-[5px] px-2 text-[11px] font-medium",
                  metric === m ? "bg-background shadow-xs" : "text-muted-foreground",
                )}
              >
                {m === "bytes" ? "By size" : "By count"}
              </button>
            ))}
          </div>
        )}
      </div>
      <BarList
        ariaLabel="Extensions"
        items={compact ? list.slice(0, LIMITS.overviewPreview) : list}
        dense={compact}
      />
    </div>
  );
}
