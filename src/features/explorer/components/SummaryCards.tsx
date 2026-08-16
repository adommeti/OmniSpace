import { ErrorState } from "@/components/states";
import { MetricCard } from "@/components/metric-card";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatDateTime } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import { toAppError } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { useScopeSummary } from "../hooks";
import { formatSize, summarySize } from "../size";
import { useWorkspace } from "../workspace-context";

/** Scope KPIs (UX_SPEC §6): one `get_scope_summary` call, never a row scan. */
export function SummaryCards({ className }: { className?: string }) {
  const { scan, state, setView } = useWorkspace();
  const summary = useScopeSummary(scan.scanId, state.scopeId);

  if (summary.isPending) {
    return (
      <div
        className={cn("grid grid-cols-2 gap-2 md:grid-cols-3 2xl:grid-cols-6", className)}
        aria-busy="true"
      >
        {Array.from({ length: 6 }, (_, i) => (
          <Skeleton key={i} className="h-[4.25rem]" />
        ))}
      </div>
    );
  }
  if (summary.isError) {
    return (
      <ErrorState
        compact
        error={toAppError(summary.error)}
        title="Summary unavailable"
        onRetry={() => void summary.refetch()}
        className={className}
      />
    );
  }
  const s = summary.data;
  const size = summarySize(s, state.sizeMode);
  const other =
    state.sizeMode === "logical"
      ? `Allocated ${formatSize(summarySize(s, "allocated"))}`
      : `Logical ${formatBytes(s.logicalBytes)}`;
  const provisional = s.partial;
  const links = s.hardLinks;

  return (
    <div className={cn("grid grid-cols-2 gap-2 md:grid-cols-3 2xl:grid-cols-6", className)}>
      <MetricCard label="Files" value={formatCount(s.fileCount)} provisional={provisional} />
      <MetricCard label="Folders" value={formatCount(s.folderCount)} provisional={provisional} />
      <MetricCard
        label={state.sizeMode === "logical" ? "Logical size" : "Allocated size"}
        value={formatSize(size)}
        hint={
          state.sizeMode === "allocated" && s.allocatedUnknownCount > 0
            ? `${formatCount(s.allocatedUnknownCount)} files without allocation info · ${other}`
            : other
        }
        provisional={provisional}
      />
      <MetricCard
        label="Newest change"
        value={
          s.newestModifiedAt === null
            ? "—"
            : formatDateTime(new Date(s.newestModifiedAt).toISOString())
        }
        provisional={provisional}
      />
      <MetricCard
        label="Hard links"
        value={links.linkEntries === 0 ? "None" : formatCount(links.extraEntries)}
        hint={
          links.linkEntries === 0
            ? "No multi-link files"
            : `${formatCount(links.linkEntries)} entries · ${formatBytes(links.extraLogicalBytes)} counted twice${links.unresolvedEntries > 0 ? ` · ${formatCount(links.unresolvedEntries)} unresolved` : ""}`
        }
        provisional={provisional}
      />
      <button
        type="button"
        className="text-left"
        onClick={() => setView("errors")}
        aria-label={`Errors: ${formatCount(s.errorCount)}. Open error view`}
      >
        <MetricCard
          label="Errors"
          value={formatCount(s.errorCount)}
          hint={s.errorCount > 0 ? "Open error list" : "Nothing skipped"}
          className={cn("h-full", s.errorCount > 0 && "border-warning/50")}
          provisional={provisional}
        />
      </button>
    </div>
  );
}
