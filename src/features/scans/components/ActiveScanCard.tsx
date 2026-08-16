import { ExternalLink, Hourglass, Network, Pause, Play, Square } from "lucide-react";
import { useState } from "react";

import { ConfirmDialog } from "@/components/confirm-dialog";
import { MetricCard } from "@/components/metric-card";
import { ProgressRow } from "@/components/progress-row";
import { ScanStateBadge, StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatDuration } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import { PHASE_LABELS } from "@/lib/scan-state";
import type { ScanSessionSnapshot, ScanSummary } from "@/lib/tauri";
import { canPauseScan } from "@/lib/tauri";

import { scanProgressPercent } from "../progress";

interface ActiveScanCardProps {
  scan: ScanSummary;
  /** Live resource/throughput view from `get_scan_diagnostics`, when available. */
  session?: ScanSessionSnapshot;
  now?: Date;
  onCancel: (scanId: string) => void;
  onPause?: (scanId: string) => void;
  onResume?: (scanId: string) => void;
  onOpen: (scanId: string) => void;
}

function Chip({ children, title }: { children: React.ReactNode; title?: string }) {
  return (
    <span
      title={title}
      className="text-muted-foreground bg-muted/60 rounded px-1.5 py-0.5 text-[11px] tabular-nums"
    >
      {children}
    </span>
  );
}

export function ActiveScanCard({
  scan,
  session,
  now,
  onCancel,
  onPause,
  onResume,
  onOpen,
}: ActiveScanCardProps) {
  const [confirmOpen, setConfirmOpen] = useState(false);
  const percent = scanProgressPercent(scan);
  const phase = scan.progress ? PHASE_LABELS[scan.progress.phase] : "Queued";
  const cancelling = scan.state === "cancelling";
  const paused = scan.state === "paused";
  const queued = scan.state === "queued";
  const pausing = scan.pauseRequested === true && !paused;
  const canPause = canPauseScan(scan) && !pausing;

  const caption = cancelling
    ? "Stopping and flushing committed batches…"
    : pausing
      ? "Pausing at the next folder boundary…"
      : paused
        ? "Paused — workers released to other scans"
        : queued
          ? "Waiting for a scan slot"
          : phase;

  return (
    <article
      aria-labelledby={`scan-${scan.scanId}-title`}
      data-testid="active-scan-card"
      className="bg-card flex flex-col gap-3 rounded-lg border p-3"
    >
      <header className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <h3 id={`scan-${scan.scanId}-title`} className="truncate text-sm font-semibold">
            {scan.displayName}
          </h3>
          <p className="text-muted-foreground truncate font-mono text-xs" title={scan.displayPath}>
            {scan.displayPath}
          </p>
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {session?.network && (
            <StatusBadge tone="info" icon={Network}>
              Network
            </StatusBadge>
          )}
          <ScanStateBadge state={scan.state} />
        </div>
      </header>

      <ProgressRow
        label={`Scan progress for ${scan.displayName}`}
        value={cancelling || paused || queued ? null : percent}
        tone={cancelling ? "warning" : paused ? "warning" : "default"}
        caption={caption}
        detail={
          percent === null || cancelling || paused || queued
            ? `${formatDuration(scan.startedAt, undefined, now)} elapsed`
            : `${Math.round(percent)}% · ${formatDuration(scan.startedAt, undefined, now)}`
        }
      />
      {scan.progress?.currentPath && !paused && (
        <p
          className="text-muted-foreground truncate font-mono text-[11px]"
          aria-live="polite"
          aria-atomic="true"
          title={scan.progress.currentPath}
        >
          {scan.progress.currentPath}
        </p>
      )}

      {session && (
        <div className="flex flex-wrap items-center gap-1.5" data-testid="scan-runtime-stats">
          <Chip title="Enumeration worker permits held right now">
            {session.workers} of {session.requestedWorkers} workers
          </Chip>
          {session.waitingForResources && (
            <Chip title="Queued until the machine has a free slot or worker">
              <Hourglass className="mr-1 inline size-3" aria-hidden="true" />
              waiting for resources
            </Chip>
          )}
          <Chip title="Objects committed to the database per second">
            {formatCount(Math.round(session.recordsPerSecond))} objects/s
          </Chip>
          <Chip title="Bytes accounted per second">
            {formatBytes(Math.round(session.bytesPerSecond))}/s
          </Chip>
          <Chip title="Times the scanner waited for the database writer">
            {formatCount(session.metrics.backpressureWaits)} backpressure waits
          </Chip>
          {session.pausedMs > 0 && (
            <Chip title="Total time this scan spent paused">
              paused {Math.round(session.pausedMs / 1000)}s
            </Chip>
          )}
        </div>
      )}

      <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
        <MetricCard label="Files" value={formatCount(scan.fileCount)} provisional />
        <MetricCard label="Folders" value={formatCount(scan.folderCount)} provisional />
        <MetricCard
          label="Logical"
          value={formatBytes(scan.logicalBytes)}
          hint={`Allocated ${formatBytes(scan.allocatedBytes)}`}
          provisional
        />
        <MetricCard
          label="Errors"
          value={formatCount(scan.errorCount)}
          className={scan.errorCount > 0 ? "border-warning/50" : undefined}
        />
      </div>

      <footer className="flex flex-wrap items-center justify-end gap-2">
        {paused && onResume && (
          <Button
            variant="outline"
            size="sm"
            onClick={() => onResume(scan.scanId)}
            aria-label={`Resume scan ${scan.displayName}`}
          >
            <Play aria-hidden="true" /> Resume
          </Button>
        )}
        {!paused && onPause && (
          <Button
            variant="outline"
            size="sm"
            onClick={() => onPause(scan.scanId)}
            disabled={!canPause}
            title={
              canPause
                ? "Park the scan and release its workers"
                : "Only a scan that is still enumerating can be paused"
            }
            aria-label={`Pause scan ${scan.displayName}`}
          >
            <Pause aria-hidden="true" /> {pausing ? "Pausing…" : "Pause"}
          </Button>
        )}
        <Button
          variant="outline"
          size="sm"
          onClick={() => setConfirmOpen(true)}
          disabled={cancelling}
          aria-label={`Cancel scan ${scan.displayName}`}
        >
          <Square aria-hidden="true" /> {cancelling ? "Cancelling…" : "Cancel"}
        </Button>
        <Button
          size="sm"
          onClick={() => onOpen(scan.scanId)}
          aria-label={`Open scan ${scan.displayName}`}
        >
          <ExternalLink aria-hidden="true" /> {paused ? "Inspect partial results" : "Open"}
        </Button>
      </footer>

      <ConfirmDialog
        open={confirmOpen}
        onOpenChange={setConfirmOpen}
        severity="warning"
        title="Cancel this scan?"
        description={`Scanning of ${scan.displayPath} stops promptly. Batches already committed are kept, and the scan is marked cancelled so you can review partial results.`}
        confirmLabel="Cancel scan"
        cancelLabel="Keep scanning"
        onConfirm={() => {
          setConfirmOpen(false);
          onCancel(scan.scanId);
        }}
      />
    </article>
  );
}
