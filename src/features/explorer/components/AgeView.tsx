import { useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount, formatPercent } from "@/lib/formatting/number";
import type { AgeBucket } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { LIMITS, useAgeBreakdown, useOwnerBreakdown, useScopeSummary } from "../hooks";
import { formatSize, rollupSize, sizeValue, summarySize } from "../size";
import { useWorkspace } from "../workspace-context";
import { BarList } from "./BarList";

const BUCKET_COLORS = [
  "var(--chart-5)",
  "var(--chart-2)",
  "var(--chart-1)",
  "var(--chart-3)",
  "var(--chart-4)",
];

function ThresholdForm({ value, onApply }: { value: number; onApply: (days: number) => void }) {
  const [draft, setDraft] = useState(String(value));
  const apply = () => {
    const days = Number(draft);
    if (Number.isInteger(days) && days >= 1 && days <= 36_500) {
      if (days !== value) onApply(days);
    } else {
      setDraft(String(value));
    }
  };
  return (
    <form
      className="flex items-center gap-2 text-xs"
      onSubmit={(e) => {
        e.preventDefault();
        apply();
      }}
    >
      <label htmlFor="older-than-days" className="text-muted-foreground">
        Stale = not modified in
      </label>
      <Input
        id="older-than-days"
        inputMode="numeric"
        className="h-8 w-20 text-xs tabular-nums"
        value={draft}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={apply}
      />
      <span className="text-muted-foreground">days</span>
      <Button type="submit" size="sm" variant="outline" className="h-8">
        Apply
      </Button>
    </form>
  );
}

function bucketLabel(bucket: AgeBucket): string {
  const fmt = (days: number) =>
    days % 365 === 0 && days >= 365
      ? `${days / 365} yr`
      : days % 30 === 0 && days >= 30
        ? `${days / 30} mo`
        : `${days} d`;
  if (bucket.maxAgeDays === null) return `Older than ${fmt(bucket.minAgeDays)}`;
  if (bucket.minAgeDays === 0) return `Last ${fmt(bucket.maxAgeDays)}`;
  return `${fmt(bucket.minAgeDays)} – ${fmt(bucket.maxAgeDays)}`;
}

/** Age/staleness view (UX_SPEC §9): default buckets + custom "older than" threshold. */
export function AgeView({ compact = false }: { compact?: boolean }) {
  const { scan, state, nowMs, update, drillToFiles } = useWorkspace();
  const [selected, setSelected] = useState<number | null>(null);

  const buckets = useAgeBreakdown(scan.scanId, { scope: state.scopeId, now: nowMs });
  const custom = useAgeBreakdown(
    scan.scanId,
    { scope: state.scopeId, thresholdsDays: [state.olderThanDays], now: nowMs },
    !compact,
  );
  const summary = useScopeSummary(scan.scanId, state.scopeId);
  const scopeBytes = summary.data ? sizeValue(summarySize(summary.data, state.sizeMode)) : 0;

  const selectedBucket = selected === null ? undefined : buckets.data?.buckets[selected];
  const owners = useOwnerBreakdown(
    scan.scanId,
    {
      scope: state.scopeId,
      staleAfterDays: selectedBucket?.minAgeDays ?? 0,
      now: nowMs,
      limit: LIMITS.overviewPreview,
    },
    !compact && selectedBucket !== undefined,
  );

  if (buckets.isPending) {
    return (
      <div className="flex flex-col gap-1.5" aria-busy="true">
        {Array.from({ length: 5 }, (_, i) => (
          <Skeleton key={i} className="h-8" />
        ))}
      </div>
    );
  }
  if (buckets.isError) {
    return (
      <ErrorState
        compact={compact}
        error={toAppError(buckets.error)}
        title="Age breakdown unavailable"
        onRetry={() => void buckets.refetch()}
      />
    );
  }
  const data = buckets.data;
  const totalFiles = data.buckets.reduce((a, b) => a + b.fileCount, 0) + data.unknownFileCount;
  if (totalFiles === 0) return <EmptyState compact={compact} title="No files in this scope" />;

  const drillBucket = (bucket: AgeBucket) =>
    drillToFiles({
      olderThanDays: bucket.minAgeDays > 0 ? bucket.minAgeDays : undefined,
      newerThanDays: bucket.maxAgeDays ?? undefined,
      objectTypes: ["file"],
    });

  const items = data.buckets.map((bucket, index) => {
    const size = rollupSize(bucket, state.sizeMode);
    return {
      key: `${bucket.minAgeDays}-${bucket.maxAgeDays ?? "inf"}`,
      label: (
        <span className="flex items-baseline gap-2">
          <span className="font-medium">{bucketLabel(bucket)}</span>
          <span className="text-muted-foreground text-[11px]">
            {formatCount(bucket.fileCount)} files
          </span>
        </span>
      ),
      name: `${bucketLabel(bucket)}: ${formatSize(size)}, ${formatCount(bucket.fileCount)} files`,
      value: sizeValue(size),
      valueLabel: formatSize(size),
      detail: scopeBytes > 0 ? formatPercent(sizeValue(size) / scopeBytes, 1) : undefined,
      color: BUCKET_COLORS[index % BUCKET_COLORS.length],
      selected: selected === index,
      onSelect: () =>
        compact ? drillBucket(bucket) : setSelected(selected === index ? null : index),
    };
  });

  const stale = custom.data?.buckets[custom.data.buckets.length - 1];
  const staleSize = stale ? rollupSize(stale, state.sizeMode) : undefined;

  return (
    <div className="flex flex-col gap-3">
      {!compact && (
        <div className="bg-card flex flex-wrap items-center gap-3 rounded-lg border p-3">
          <ThresholdForm
            key={state.olderThanDays}
            value={state.olderThanDays}
            onApply={(days) => {
              update({ olderThanDays: days });
              setSelected(null);
            }}
          />
          <div className="min-w-0 flex-1 text-sm" aria-live="polite">
            {custom.isPending && (
              <span className="text-muted-foreground text-xs">Calculating…</span>
            )}
            {custom.isError && (
              <span className="text-destructive text-xs">{toAppError(custom.error).message}</span>
            )}
            {stale && staleSize && (
              <>
                <span className="font-semibold tabular-nums">{formatSize(staleSize)}</span>{" "}
                <span className="text-muted-foreground text-xs">
                  in {formatCount(stale.fileCount)} files older than{" "}
                  {formatCount(state.olderThanDays)} days
                  {scopeBytes > 0 &&
                    ` · ${formatPercent(sizeValue(staleSize) / scopeBytes, 1)} of scope`}
                </span>
              </>
            )}
          </div>
          {stale && (
            <Button
              size="sm"
              variant="secondary"
              className="h-8"
              onClick={() =>
                drillToFiles({ olderThanDays: state.olderThanDays, objectTypes: ["file"] })
              }
            >
              List stale files
            </Button>
          )}
        </div>
      )}

      <div>
        <p className="text-muted-foreground mb-1 text-xs">
          Files by last-modified age{data.partial ? " (provisional — scan still running)" : ""}.{" "}
          {compact ? "Click a bucket to list its files." : "Select a bucket to see who owns it."}
        </p>
        <BarList ariaLabel="Age buckets" items={items} dense={compact} />
        {data.unknownFileCount > 0 && (
          <p className="text-muted-foreground mt-1 text-[11px]">
            {formatCount(data.unknownFileCount)} files without a modification time (
            {formatBytes(data.unknownLogicalBytes)}) are not bucketed.
          </p>
        )}
      </div>

      {!compact && selectedBucket && (
        <div className="bg-card rounded-lg border p-3">
          <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-sm font-medium">
              {bucketLabel(selectedBucket)} · owners of files older than{" "}
              {formatCount(selectedBucket.minAgeDays)} days
            </h3>
            <Button
              size="sm"
              variant="secondary"
              className="h-7"
              onClick={() => drillBucket(selectedBucket)}
            >
              List these files
            </Button>
          </div>
          {owners.isPending && <Skeleton className="h-24" />}
          {owners.isError && (
            <p className="text-destructive text-xs">{toAppError(owners.error).message}</p>
          )}
          {owners.data &&
            (owners.data.items.every((o) => o.ownerSid === null) ? (
              <p className="text-muted-foreground text-xs">
                Owner information was not collected for this scan (Admin profile collects it).
              </p>
            ) : (
              <BarList
                ariaLabel="Owners in bucket"
                dense
                items={owners.data.items
                  .filter((o) => o.staleFileCount > 0)
                  .sort((a, b) => b.staleLogicalBytes - a.staleLogicalBytes)
                  .map((o) => ({
                    key: o.ownerSid ?? "none",
                    label: (
                      <span className={cn(o.ownerName === null && "font-mono text-[11px]")}>
                        {o.ownerName ?? o.ownerSid ?? "Owner not collected"}
                      </span>
                    ),
                    name: `${o.ownerName ?? o.ownerSid ?? "unknown"}: ${formatBytes(o.staleLogicalBytes)}`,
                    value: o.staleLogicalBytes,
                    valueLabel: formatBytes(o.staleLogicalBytes),
                    detail: `${formatCount(o.staleFileCount)} files`,
                    color: "var(--chart-4)",
                    onSelect:
                      o.ownerSid === null
                        ? undefined
                        : () =>
                            drillToFiles({
                              ownerSids: [o.ownerSid!],
                              olderThanDays: selectedBucket.minAgeDays || undefined,
                              newerThanDays: selectedBucket.maxAgeDays ?? undefined,
                              objectTypes: ["file"],
                            }),
                  }))}
              />
            ))}
        </div>
      )}
    </div>
  );
}
