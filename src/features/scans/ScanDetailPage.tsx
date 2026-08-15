import { ArrowLeft, Square } from "lucide-react";
import { useState } from "react";

import { ConfirmDialog } from "@/components/confirm-dialog";
import { MetricCard } from "@/components/metric-card";
import { ProgressRow } from "@/components/progress-row";
import { EmptyState, ErrorState } from "@/components/states";
import { ScanSourceBadge, ScanStateBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { useNow } from "@/hooks/use-now";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatDateTime, formatDuration } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import { SCAN_PROFILE_DESCRIPTORS } from "@/lib/scan-profiles";
import { PHASE_LABELS } from "@/lib/scan-state";
import { isActiveScan, toAppError } from "@/lib/tauri";

import { useCancelScan, useScan } from "./hooks";
import { scanProgressPercent } from "./progress";

interface ScanDetailPageProps {
  scanId: string;
  onBack: () => void;
}

/**
 * Scan workspace shell (UX_SPEC §6). Live header/progress now; the explorer,
 * analytics and error tabs plug in with the query phase.
 */
export function ScanDetailPage({ scanId, onBack }: ScanDetailPageProps) {
  const scan = useScan(scanId);
  const cancel = useCancelScan();
  const now = useNow(1_000);
  const [confirmOpen, setConfirmOpen] = useState(false);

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

  return (
    <div className="mx-auto flex max-w-[1600px] flex-col gap-4">
      <nav
        aria-label="Breadcrumb"
        className="text-muted-foreground flex items-center gap-1 text-xs"
      >
        <Button variant="ghost" size="sm" className="-ml-2 h-7 px-2" onClick={onBack}>
          <ArrowLeft aria-hidden="true" /> Scans
        </Button>
        <span aria-hidden="true">/</span>
        <span className="text-foreground truncate font-medium">{s.displayName}</span>
      </nav>

      <header className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="truncate text-lg font-semibold tracking-tight">{s.displayName}</h2>
            <ScanStateBadge state={s.state} />
            <ScanSourceBadge source={s.source} />
          </div>
          <p className="text-muted-foreground truncate font-mono text-xs" title={s.displayPath}>
            {s.displayPath}
          </p>
          <p className="text-muted-foreground mt-1 text-xs">
            {SCAN_PROFILE_DESCRIPTORS[s.profile].label} profile · started{" "}
            {formatDateTime(s.startedAt)}
            {s.completedAt && ` · finished ${formatDateTime(s.completedAt)}`}
            {` · ${formatDuration(s.startedAt, s.completedAt, now)}`}
          </p>
        </div>
        {active && (
          <Button
            variant="outline"
            onClick={() => setConfirmOpen(true)}
            disabled={cancelling}
            aria-label={`Cancel scan ${s.displayName}`}
          >
            <Square aria-hidden="true" /> {cancelling ? "Cancelling…" : "Cancel scan"}
          </Button>
        )}
      </header>

      {active && (
        <div className="bg-card flex flex-col gap-2 rounded-lg border p-3">
          <ProgressRow
            label={`Scan progress for ${s.displayName}`}
            value={cancelling ? null : percent}
            tone={cancelling ? "warning" : "default"}
            caption={cancelling ? "Stopping and flushing committed batches…" : (phase ?? "Queued")}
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

      <div className="grid grid-cols-2 gap-2 md:grid-cols-4">
        <MetricCard label="Files" value={formatCount(s.fileCount)} provisional={active} />
        <MetricCard label="Folders" value={formatCount(s.folderCount)} provisional={active} />
        <MetricCard
          label="Logical size"
          value={formatBytes(s.logicalBytes)}
          hint={`Allocated ${formatBytes(s.allocatedBytes)}`}
          provisional={active}
        />
        <MetricCard
          label="Errors"
          value={formatCount(s.errorCount)}
          className={s.errorCount > 0 ? "border-warning/50" : undefined}
          provisional={active}
        />
      </div>

      <div className="grid gap-4 lg:grid-cols-2">
        <Card>
          <CardHeader>
            <CardTitle>Explorer</CardTitle>
            <CardDescription>Folder tree, largest files and search for this scan.</CardDescription>
          </CardHeader>
          <CardContent>
            <EmptyState
              compact
              title={active ? "Available when enumeration finishes" : "Available in a later phase"}
              description="Tree and file grids are query-backed and land with the scan database phase."
            />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Scan errors</CardTitle>
            <CardDescription>
              Inaccessible folders and other problems are preserved, never skipped silently.
            </CardDescription>
          </CardHeader>
          <CardContent>
            <EmptyState
              compact
              title={
                s.errorCount > 0
                  ? `${formatCount(s.errorCount)} recorded so far`
                  : "No errors recorded"
              }
              description="The full error list is available once per-scan databases are queryable."
            />
          </CardContent>
        </Card>
      </div>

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
