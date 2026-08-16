import { BarChart3, Clock, FileType2, LayoutGrid, Users } from "lucide-react";

import type { WorkspaceView } from "@/app/routes";
import { EmptyState, ErrorState } from "@/components/states";
import { ScanStateBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { partitionScans, useScans } from "@/features/scans";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatRelative } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import { toAppError } from "@/lib/tauri";

interface AnalyticsPageProps {
  onOpenScan: (scanId: string, view: WorkspaceView) => void;
}

const VIEWS: { id: WorkspaceView; label: string; icon: typeof BarChart3 }[] = [
  { id: "treemap", label: "Treemap", icon: LayoutGrid },
  { id: "extensions", label: "Extensions", icon: FileType2 },
  { id: "age", label: "Age", icon: Clock },
  { id: "owners", label: "Owners", icon: Users },
];

/**
 * Analyze entry point (UX_SPEC §2): pick a scan, jump straight into one of its
 * analytic views. The views themselves live in the scan workspace so scope,
 * size mode and filters stay in one URL.
 */
export function AnalyticsPage({ onOpenScan }: AnalyticsPageProps) {
  const scans = useScans();
  if (scans.isPending) {
    return (
      <div className="mx-auto flex max-w-4xl flex-col gap-3" aria-busy="true">
        <Skeleton className="h-8 w-48" />
        <Skeleton className="h-24" />
        <Skeleton className="h-24" />
      </div>
    );
  }
  if (scans.isError) {
    return (
      <div className="mx-auto max-w-2xl">
        <ErrorState error={toAppError(scans.error)} onRetry={() => void scans.refetch()} />
      </div>
    );
  }
  const { active, recent } = partitionScans(scans.data);
  const analyzable = [...recent, ...active].filter((s) => s.fileCount + s.folderCount > 0);
  const now = new Date();

  return (
    <section aria-labelledby="analyze-title" className="mx-auto flex max-w-4xl flex-col gap-4">
      <div>
        <h2 id="analyze-title" className="text-lg font-semibold tracking-tight">
          Analyze
        </h2>
        <p className="text-muted-foreground text-sm">
          Treemap, extension, age and owner analytics for a scan. Every view is scoped, so you can
          narrow to a folder from the tree and drill into the file list.
        </p>
      </div>
      {analyzable.length === 0 ? (
        <EmptyState
          icon={BarChart3}
          title="No scans to analyze yet"
          description="Run a scan from Home or the Scans page; it appears here as soon as results are stored."
        />
      ) : (
        <ul className="flex flex-col gap-2">
          {analyzable.map((scan) => (
            <li
              key={scan.scanId}
              className="bg-card flex flex-wrap items-center gap-3 rounded-lg border p-3"
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="truncate text-sm font-medium">{scan.displayName}</span>
                  <ScanStateBadge state={scan.state} />
                </div>
                <p
                  className="text-muted-foreground truncate font-mono text-xs"
                  title={scan.displayPath}
                >
                  {scan.displayPath}
                </p>
                <p className="text-muted-foreground text-xs">
                  {formatCount(scan.fileCount)} files · {formatBytes(scan.logicalBytes)} logical ·{" "}
                  {formatRelative(scan.completedAt ?? scan.startedAt, now)}
                </p>
              </div>
              <div className="flex flex-wrap gap-1">
                {VIEWS.map(({ id, label, icon: Icon }) => (
                  <Button
                    key={id}
                    variant="outline"
                    size="sm"
                    onClick={() => onOpenScan(scan.scanId, id)}
                    aria-label={`${label} for ${scan.displayName}`}
                  >
                    <Icon aria-hidden="true" /> {label}
                  </Button>
                ))}
              </div>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
