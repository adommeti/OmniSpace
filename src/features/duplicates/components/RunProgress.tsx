import { CircleCheck, CircleSlash, Loader2, OctagonX, TriangleAlert } from "lucide-react";

import { MetricCard } from "@/components/metric-card";
import { ProgressRow } from "@/components/progress-row";
import { StatusBadge, type StatusTone } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import type { AppError, DuplicatePhase, DuplicateRun, DuplicateRunState } from "@/lib/tauri";
import { isActiveDuplicateRun } from "@/lib/tauri";

const PHASE_LABELS: Record<DuplicatePhase, string> = {
  candidates: "Grouping by size",
  fingerprinting: "Sampling candidates",
  hashing: "Hashing candidates",
  verifying: "Comparing bytes",
  grouping: "Writing results",
};

const STATE_LABELS: Record<DuplicateRunState, { text: string; tone: StatusTone }> = {
  running: { text: "Running", tone: "info" },
  completed: { text: "Completed", tone: "success" },
  completedWithErrors: { text: "Completed with errors", tone: "warning" },
  cancelled: { text: "Cancelled", tone: "neutral" },
  failed: { text: "Failed", tone: "destructive" },
};

const STATE_ICONS = {
  running: Loader2,
  completed: CircleCheck,
  completedWithErrors: TriangleAlert,
  cancelled: CircleSlash,
  failed: OctagonX,
} as const;

interface RunProgressProps {
  run: DuplicateRun;
  onCancel: () => void;
  onDelete: () => void;
  busy: boolean;
  actionError?: AppError | null;
}

/**
 * Status, staged progress and the run's headline numbers (UX_SPEC §10).
 * "Recoverable" is deliberate wording: the app reports what could be freed, it
 * does not propose deleting anything.
 */
export function RunProgress({
  run,
  onCancel,
  onDelete,
  busy,
  actionError = null,
}: RunProgressProps) {
  const active = isActiveDuplicateRun(run);
  const label = STATE_LABELS[run.state];
  const percent =
    run.candidateFiles > 0
      ? Math.min(100, Math.round(((run.hashedFiles + run.failureCount) / run.candidateFiles) * 100))
      : null;

  return (
    <section
      aria-labelledby="dup-run"
      className="bg-card flex flex-col gap-3 rounded-lg border p-4"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="min-w-0">
          <h3 id="dup-run" className="flex items-center gap-2 text-sm font-semibold">
            <StatusBadge tone={label.tone} icon={STATE_ICONS[run.state]} spinning={active}>
              {label.text}
            </StatusBadge>
            <span className="truncate font-normal">{run.scopeSummary}</span>
          </h3>
          <p className="text-muted-foreground text-xs">
            {formatCount(run.scopeCount)} scope{run.scopeCount === 1 ? "" : "s"} ·{" "}
            {run.algorithm.toUpperCase()}
            {run.verifyBytes && " · byte-verified"} · files under {formatBytes(run.minSizeBytes)}{" "}
            skipped
          </p>
        </div>
        <div className="flex items-center gap-2">
          {active ? (
            <Button variant="outline" size="sm" onClick={onCancel} disabled={busy}>
              Cancel
            </Button>
          ) : (
            <Button variant="ghost" size="sm" onClick={onDelete} disabled={busy}>
              Delete analysis
            </Button>
          )}
        </div>
      </div>

      {run.failure && (
        <p role="alert" className="text-destructive text-xs">
          {run.failure.message}
        </p>
      )}

      {actionError && (
        <p role="alert" className="text-destructive text-xs">
          {actionError.message}
        </p>
      )}

      {active && (
        <ProgressRow
          label={`Duplicate analysis progress for ${run.scopeSummary}`}
          value={percent}
          caption={run.phase ? PHASE_LABELS[run.phase] : "Working"}
          detail={`${formatCount(run.hashedFiles)} / ${formatCount(run.candidateFiles)} hashed`}
        />
      )}

      <div className="grid gap-2 sm:grid-cols-2 xl:grid-cols-4">
        <MetricCard label="Confirmed groups" value={formatCount(run.groupCount)} />
        <MetricCard
          label="Duplicate files"
          value={formatCount(run.duplicateFiles)}
          hint={`${formatCount(run.candidateFiles)} candidates examined`}
        />
        <MetricCard
          label="Recoverable"
          value={formatBytes(run.redundantBytes)}
          hint="If each group kept one copy"
        />
        <MetricCard
          label="Read during analysis"
          value={formatBytes(run.bytesRead)}
          hint={
            run.failureCount > 0
              ? `${formatCount(run.failureCount)} could not be read`
              : "No read failures"
          }
        />
      </div>
    </section>
  );
}
