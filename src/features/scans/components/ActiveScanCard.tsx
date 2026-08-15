import { ExternalLink, Square } from "lucide-react";
import { useState } from "react";

import { ConfirmDialog } from "@/components/confirm-dialog";
import { MetricCard } from "@/components/metric-card";
import { ProgressRow } from "@/components/progress-row";
import { ScanStateBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatDuration } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import { PHASE_LABELS } from "@/lib/scan-state";
import type { ScanSummary } from "@/lib/tauri";

import { scanProgressPercent } from "../progress";

interface ActiveScanCardProps {
  scan: ScanSummary;
  now?: Date;
  onCancel: (scanId: string) => void;
  onOpen: (scanId: string) => void;
}

export function ActiveScanCard({ scan, now, onCancel, onOpen }: ActiveScanCardProps) {
  const [confirmOpen, setConfirmOpen] = useState(false);
  const percent = scanProgressPercent(scan);
  const phase = scan.progress ? PHASE_LABELS[scan.progress.phase] : "Queued";
  const cancelling = scan.state === "cancelling";

  return (
    <article
      aria-labelledby={`scan-${scan.scanId}-title`}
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
        <ScanStateBadge state={scan.state} />
      </header>

      <ProgressRow
        label={`Scan progress for ${scan.displayName}`}
        value={cancelling ? null : percent}
        tone={cancelling ? "warning" : "default"}
        caption={cancelling ? "Stopping and flushing committed batches…" : phase}
        detail={
          percent === null || cancelling
            ? `${formatDuration(scan.startedAt, undefined, now)} elapsed`
            : `${Math.round(percent)}% · ${formatDuration(scan.startedAt, undefined, now)}`
        }
      />
      {scan.progress?.currentPath && (
        <p
          className="text-muted-foreground truncate font-mono text-[11px]"
          aria-live="polite"
          aria-atomic="true"
          title={scan.progress.currentPath}
        >
          {scan.progress.currentPath}
        </p>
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
          <ExternalLink aria-hidden="true" /> Open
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
