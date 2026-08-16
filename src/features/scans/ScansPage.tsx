import { FolderSearch } from "lucide-react";

import { EmptyState, ErrorState } from "@/components/states";
import { Skeleton } from "@/components/ui/skeleton";
import { useNow } from "@/hooks/use-now";
import { toAppError } from "@/lib/tauri";

import { ActiveScanCard } from "./components/ActiveScanCard";
import { RecentScansTable } from "./components/RecentScansTable";
import { ResourcePanel } from "./components/ResourcePanel";
import {
  partitionScans,
  useCancelScan,
  usePauseScan,
  useResumeScan,
  useScanDiagnostics,
  useScans,
} from "./hooks";

interface ScansPageProps {
  onOpenScan: (scanId: string) => void;
}

/**
 * Active-scan dashboard plus history: global resource meters, one live card
 * per running/queued/paused scan with its own controls, and a dense table of
 * finished scans.
 */
export function ScansPage({ onOpenScan }: ScansPageProps) {
  const scans = useScans();
  const cancel = useCancelScan();
  const pause = usePauseScan();
  const resume = useResumeScan();
  const now = useNow(1_000);
  const { active, recent } = partitionScans(scans.data ?? []);
  const diagnostics = useScanDiagnostics(active.length > 0);
  const sessions = new Map(diagnostics.data?.sessions.map((s) => [s.scanId, s]) ?? []);

  return (
    <div className="mx-auto flex max-w-[1600px] flex-col gap-6">
      <div>
        <h2 className="text-lg font-semibold tracking-tight">Scans</h2>
        <p className="text-muted-foreground text-sm">
          Every scan on this machine. Each runs independently, shares a bounded worker budget, and
          can be opened, paused or cancelled while running.
        </p>
      </div>
      {scans.isPending && <Skeleton className="h-64" />}
      {scans.isError && (
        <ErrorState error={toAppError(scans.error)} onRetry={() => void scans.refetch()} />
      )}
      {scans.isSuccess && (
        <>
          <ResourcePanel
            diagnostics={diagnostics.data}
            isPending={diagnostics.isPending}
            error={diagnostics.isError ? diagnostics.error : undefined}
            onRetry={() => void diagnostics.refetch()}
          />
          <section aria-labelledby="scans-active" className="flex flex-col gap-2">
            <h3 id="scans-active" className="text-sm font-semibold">
              Active <span className="text-muted-foreground font-normal">{active.length}</span>
            </h3>
            {active.length === 0 ? (
              <EmptyState
                compact
                icon={FolderSearch}
                title="No scans running"
                description="Start one from Home → Add location."
              />
            ) : (
              <div className="grid gap-3 xl:grid-cols-2">
                {active.map((scan) => (
                  <ActiveScanCard
                    key={scan.scanId}
                    scan={scan}
                    session={sessions.get(scan.scanId)}
                    now={now}
                    onCancel={(id) => cancel.mutate(id)}
                    onPause={(id) => pause.mutate(id)}
                    onResume={(id) => resume.mutate(id)}
                    onOpen={onOpenScan}
                  />
                ))}
              </div>
            )}
          </section>
          <section aria-labelledby="scans-finished" className="flex flex-col gap-2">
            <h3 id="scans-finished" className="text-sm font-semibold">
              Finished <span className="text-muted-foreground font-normal">{recent.length}</span>
            </h3>
            {recent.length === 0 ? (
              <EmptyState compact title="No finished scans" />
            ) : (
              <RecentScansTable scans={recent} now={now} onOpen={onOpenScan} />
            )}
          </section>
        </>
      )}
    </div>
  );
}
