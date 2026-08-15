import { FolderSearch, HardDrive } from "lucide-react";
import { useState } from "react";

import { ConfirmDialog, type ConfirmSeverity } from "@/components/confirm-dialog";
import { MetricCard } from "@/components/metric-card";
import { ProgressRow } from "@/components/progress-row";
import { EmptyState, ErrorState, PermissionState } from "@/components/states";
import { ScanStateBadge, StatusBadge } from "@/components/status-badge";
import { SCAN_STATE_DESCRIPTORS } from "@/lib/scan-state";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { ActiveScanCard, RecentScansTable } from "@/features/scans";
import { MOCK_NOW, createSeedScans } from "@/lib/backend";
import type { ScanState } from "@/lib/tauri";

const MOCK_SCANS = createSeedScans(MOCK_NOW);

function Demo({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="flex flex-col gap-2">
      <h2 className="text-sm font-semibold">{title}</h2>
      <div className="bg-card rounded-lg border p-3">{children}</div>
    </section>
  );
}

/**
 * Dev-only catalogue of shared components and mock scan states. Serves the
 * role Storybook would (the repo has no Storybook convention).
 */
export function DesignDemoPage() {
  const [confirm, setConfirm] = useState<ConfirmSeverity | null>(null);
  const running = MOCK_SCANS.find((s) => s.state === "running");
  const cancelling = MOCK_SCANS.find((s) => s.state === "cancelling");

  return (
    <div className="mx-auto flex max-w-[1400px] flex-col gap-6">
      <Demo title="Status badges">
        <div className="flex flex-wrap gap-2">
          {(Object.keys(SCAN_STATE_DESCRIPTORS) as ScanState[]).map((state) => (
            <ScanStateBadge key={state} state={state} />
          ))}
          <StatusBadge tone="info">Info</StatusBadge>
          <Badge>Default badge</Badge>
          <Badge variant="outline">Outline</Badge>
        </div>
      </Demo>

      <Demo title="Metric cards">
        <div className="grid grid-cols-2 gap-2 md:grid-cols-4">
          <MetricCard label="Files" value="1,284,301" icon={FolderSearch} provisional />
          <MetricCard label="Logical" value="1.20 TiB" hint="Allocated 1.28 TiB" icon={HardDrive} />
          <MetricCard label="Allocated" value="Unavailable" hint="SMB target" />
          <MetricCard label="Errors" value="2,417" className="border-warning/50" />
        </div>
      </Demo>

      <Demo title="Progress rows">
        <div className="flex flex-col gap-3">
          <ProgressRow
            label="Determinate"
            value={62}
            caption="Enumerating files"
            detail="62% · 7m 12s"
          />
          <ProgressRow
            label="Indeterminate"
            value={null}
            caption="Resolving owners"
            detail="41m elapsed"
          />
          <ProgressRow label="Warning" value={null} tone="warning" caption="Stopping…" />
          <ProgressRow
            label="Complete"
            value={100}
            tone="success"
            caption="Finalized"
            detail="100%"
          />
        </div>
      </Demo>

      <Demo title="Empty / error / permission states">
        <div className="grid gap-3 lg:grid-cols-3">
          <EmptyState
            compact
            title="No scans running"
            description="Start a scan from a saved location."
          />
          <ErrorState
            compact
            error={{
              code: "SHARE_UNREACHABLE",
              category: "network",
              message: "\\\\nas-old\\archive could not be reached.",
              details: "The network path was not found.",
              retryable: true,
              osCode: 53,
            }}
            onRetry={() => undefined}
          />
          <PermissionState
            compact
            resource="\\\\fs02.corp.example\\home$\\jsmith"
            action={
              <Button size="sm" variant="outline">
                Rescan elevated…
              </Button>
            }
          />
        </div>
      </Demo>

      <Demo title="Loading skeletons">
        <div className="flex flex-col gap-2">
          <Skeleton className="h-4 w-1/3" />
          <Skeleton className="h-4 w-2/3" />
          <Skeleton className="h-24" />
        </div>
      </Demo>

      <Demo title="Confirmation dialog severities">
        <div className="flex flex-wrap gap-2">
          {(["neutral", "warning", "destructive"] as const).map((s) => (
            <Button
              key={s}
              variant={s === "destructive" ? "destructive" : "outline"}
              onClick={() => setConfirm(s)}
            >
              {s}
            </Button>
          ))}
        </div>
        <ConfirmDialog
          open={confirm !== null}
          onOpenChange={(o) => !o && setConfirm(null)}
          severity={confirm ?? "neutral"}
          title={confirm === "destructive" ? "Permanently delete 12 files?" : "Move 12 files?"}
          description="Demo of the shared confirmation foundation."
          confirmLabel={confirm === "destructive" ? "Delete permanently" : "Continue"}
          onConfirm={() => setConfirm(null)}
        />
      </Demo>

      <Demo title="Active scan cards">
        <div className="grid gap-3 xl:grid-cols-2">
          {running && (
            <ActiveScanCard
              scan={running}
              now={MOCK_NOW}
              onCancel={() => undefined}
              onOpen={() => undefined}
            />
          )}
          {cancelling && (
            <ActiveScanCard
              scan={cancelling}
              now={MOCK_NOW}
              onCancel={() => undefined}
              onOpen={() => undefined}
            />
          )}
        </div>
      </Demo>

      <Demo title="Recent scans (all terminal states)">
        <RecentScansTable
          scans={MOCK_SCANS.filter((s) => !["running", "cancelling", "queued"].includes(s.state))}
          now={MOCK_NOW}
          onOpen={() => undefined}
        />
      </Demo>
    </div>
  );
}
