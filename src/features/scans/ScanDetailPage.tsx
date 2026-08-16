import { ArrowLeft, Square } from "lucide-react";
import { useCallback, useMemo, useState } from "react";

import type { WorkspaceView } from "@/app/routes";
import { ConfirmDialog } from "@/components/confirm-dialog";
import { ProgressRow } from "@/components/progress-row";
import { EmptyState, ErrorState } from "@/components/states";
import { ScanSourceBadge, ScanStateBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { ScanWorkspace, workspaceStateFromRoute, type WorkspaceState } from "@/features/explorer";
import { useNow } from "@/hooks/use-now";
import { formatDateTime, formatDuration } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import { SCAN_PROFILE_DESCRIPTORS } from "@/lib/scan-profiles";
import { PHASE_LABELS } from "@/lib/scan-state";
import { isActiveScan, toAppError } from "@/lib/tauri";

import { useCancelScan, useScan } from "./hooks";
import { scanProgressPercent } from "./progress";

interface ScanDetailPageProps {
  scanId: string;
  /** Workspace view/params from the route (restorable state lives in the URL). */
  view?: WorkspaceView;
  params?: Readonly<Record<string, string>>;
  onBack: () => void;
  onWorkspaceChange: (next: WorkspaceState) => void;
}

/**
 * Scan detail = compact live header (state, progress, cancel) + the query-backed
 * workspace (UX_SPEC §6): tree, breadcrumb, size toggle, files/treemap/analytics/errors.
 */
export function ScanDetailPage({
  scanId,
  view,
  params,
  onBack,
  onWorkspaceChange,
}: ScanDetailPageProps) {
  const scan = useScan(scanId);
  const cancel = useCancelScan();
  const now = useNow(1_000);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const workspaceState = useMemo(() => workspaceStateFromRoute(view, params), [view, params]);
  const onStateChange = useCallback(
    (next: WorkspaceState) => onWorkspaceChange(next),
    [onWorkspaceChange],
  );

  if (scan.isPending) {
    return (
      <div className="mx-auto flex max-w-[1600px] flex-col gap-4" aria-busy="true">
        <Skeleton className="h-8 w-64" />
        <Skeleton className="h-24" />
        <Skeleton className="h-40" />
      </div>
    );
  }
  if (scan.isError) {
    return (
      <div className="mx-auto max-w-2xl">
        <ErrorState
          error={toAppError(scan.error)}
          onRetry={() => void scan.refetch()}
          action={
            <Button variant="outline" onClick={onBack}>
              <ArrowLeft aria-hidden="true" /> Back to scans
            </Button>
          }
        />
      </div>
    );
  }

  const s = scan.data;
  const active = isActiveScan(s);
  const cancelling = s.state === "cancelling";
  const percent = scanProgressPercent(s);
  const phase = s.progress ? PHASE_LABELS[s.progress.phase] : undefined;

  const hasData =
    s.state !== "queued" && !(s.state === "failed" && s.fileCount === 0 && s.folderCount === 0);

  return (
    <div className="flex h-full min-h-0 flex-col gap-3">
      <header className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1">
        <Button
          variant="ghost"
          size="sm"
          className="-ml-2 h-7 px-2"
          onClick={onBack}
          aria-label="Back to scans"
        >
          <ArrowLeft aria-hidden="true" /> Scans
        </Button>
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
          <h2 className="truncate text-base font-semibold tracking-tight">{s.displayName}</h2>
          <ScanStateBadge state={s.state} />
          <ScanSourceBadge source={s.source} />
          <span
            className="text-muted-foreground hidden truncate font-mono text-xs lg:inline"
            title={s.displayPath}
          >
            {s.displayPath}
          </span>
          <span className="text-muted-foreground hidden text-xs xl:inline">
            · {SCAN_PROFILE_DESCRIPTORS[s.profile].label} · started {formatDateTime(s.startedAt)} ·{" "}
            {formatDuration(s.startedAt, s.completedAt, now)}
          </span>
        </div>
        {active && (
          <Button
            variant="outline"
            size="sm"
            onClick={() => setConfirmOpen(true)}
            disabled={cancelling}
            aria-label={`Cancel scan ${s.displayName}`}
          >
            <Square aria-hidden="true" /> {cancelling ? "Cancelling…" : "Cancel scan"}
          </Button>
        )}
      </header>

      {active && (
        <div className="bg-card flex shrink-0 flex-col gap-1 rounded-lg border px-3 py-2">
          <ProgressRow
            label={`Scan progress for ${s.displayName}`}
            value={cancelling ? null : percent}
            tone={cancelling ? "warning" : "default"}
            caption={
              cancelling
                ? "Stopping and flushing committed batches…"
                : `${phase ?? "Queued"} · ${formatCount(s.fileCount)} files so far · results below are provisional`
            }
            detail={percent === null || cancelling ? undefined : `${Math.round(percent)}%`}
          />
          {s.progress?.currentPath && (
            <p
              className="text-muted-foreground truncate font-mono text-[11px]"
              aria-live="polite"
              aria-atomic="true"
              title={s.progress.currentPath}
            >
              {s.progress.currentPath}
            </p>
          )}
        </div>
      )}

      {s.failure && <ErrorState compact error={s.failure} title="Scan failed" />}

      {hasData ? (
        <ScanWorkspace
          scan={s}
          state={workspaceState}
          onStateChange={onStateChange}
          className="min-h-0 flex-1"
        />
      ) : (
        <EmptyState
          title={s.state === "queued" ? "Waiting for a scan slot" : "No results were stored"}
          description={
            s.state === "queued"
              ? "The workspace opens as soon as enumeration starts committing batches."
              : "The scan failed before any folder was recorded, so there is nothing to explore."
          }
        />
      )}

      <ConfirmDialog
        open={confirmOpen}
        onOpenChange={setConfirmOpen}
        severity="warning"
        title="Cancel this scan?"
        description={`Scanning of ${s.displayPath} stops promptly. Batches already committed are kept, and the scan is marked cancelled so you can review partial results.`}
        confirmLabel="Cancel scan"
        cancelLabel="Keep scanning"
        onConfirm={() => {
          setConfirmOpen(false);
          cancel.mutate(s.scanId);
        }}
      />
    </div>
  );
}
