import { Download, FolderPlus, FolderSearch } from "lucide-react";
import { useState, type ReactNode } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { ImportScanDialog } from "@/features/import-export";
import {
  AddLocationDialog,
  SavedLocationsList,
  useRemoveSavedLocation,
  useSavedLocations,
  useUpdateSavedLocation,
} from "@/features/locations";
import type { AddLocationInitial } from "@/features/locations/components/AddLocationDialog";
import {
  ActiveScanCard,
  RecentScansTable,
  partitionScans,
  useCancelScan,
  usePauseScan,
  useResumeScan,
  useScanDiagnostics,
  useScans,
} from "@/features/scans";
import { useNow } from "@/hooks/use-now";
import type { SavedLocation } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

interface SectionProps {
  title: string;
  count?: number;
  action?: ReactNode;
  children: ReactNode;
}

function Section({ title, count, action, children }: SectionProps) {
  const id = `section-${title.toLowerCase().replace(/\s+/g, "-")}`;
  return (
    <section aria-labelledby={id} className="flex flex-col gap-2">
      <div className="flex items-center justify-between gap-2">
        <h2 id={id} className="text-sm font-semibold">
          {title}
          {count !== undefined && (
            <span className="text-muted-foreground ml-1.5 text-xs font-normal tabular-nums">
              {count}
            </span>
          )}
        </h2>
        {action}
      </div>
      {children}
    </section>
  );
}

interface HomePageProps {
  onOpenScan?: (scanId: string) => void;
}

export function HomePage({ onOpenScan = () => undefined }: HomePageProps) {
  const scans = useScans();
  const locations = useSavedLocations();
  const cancel = useCancelScan();
  const pause = usePauseScan();
  const resume = useResumeScan();
  const updateLocation = useUpdateSavedLocation();
  const removeLocation = useRemoveSavedLocation();
  const now = useNow(1_000);
  const [dialog, setDialog] = useState<{ open: boolean; initial?: AddLocationInitial }>({
    open: false,
  });
  const [importOpen, setImportOpen] = useState(false);

  const openAddLocation = () => setDialog({ open: true });
  const scanSavedLocation = (loc: SavedLocation) =>
    setDialog({
      open: true,
      initial: {
        targets: [
          {
            displayPath: loc.displayPath,
            targetKind: loc.targetKind,
            displayName: loc.displayName,
            access: loc.access,
            capacityBytes: null,
            freeBytes: null,
            warnings: [],
          },
        ],
        profile: loc.defaultProfile,
        exclusions: loc.defaultExclusions,
      },
    });

  const { active, recent } = partitionScans(scans.data ?? []);
  const diagnostics = useScanDiagnostics(active.length > 0);
  const sessions = new Map(diagnostics.data?.sessions.map((s) => [s.scanId, s]) ?? []);

  return (
    <div className="mx-auto flex max-w-[1600px] flex-col gap-6">
      {/* Compact hero: product framing + primary actions. */}
      <div className="flex flex-wrap items-end justify-between gap-3">
        <div>
          <h2 className="text-lg font-semibold tracking-tight">Storage overview</h2>
          <p className="text-muted-foreground text-sm">
            Scan local volumes and network shares, then analyse where capacity goes.
          </p>
        </div>
        <div className="flex shrink-0 gap-2">
          <Button onClick={openAddLocation}>
            <FolderPlus aria-hidden="true" /> Add location
          </Button>
          <Button variant="outline" onClick={() => setImportOpen(true)}>
            <Download aria-hidden="true" /> Import scan
          </Button>
        </div>
      </div>

      <Section title="Active scans" count={scans.isSuccess ? active.length : undefined}>
        {scans.isPending && <Skeleton className="h-40" />}
        {scans.isError && (
          <ErrorState
            error={toAppError(scans.error)}
            onRetry={() => void scans.refetch()}
            compact
          />
        )}
        {scans.isSuccess && active.length === 0 && (
          <EmptyState
            compact
            icon={FolderSearch}
            title="No scans running"
            description="Start a scan from a saved location or add a new one."
            action={
              <Button size="sm" onClick={openAddLocation}>
                <FolderPlus aria-hidden="true" /> Add location
              </Button>
            }
          />
        )}
        {scans.isSuccess && active.length > 0 && (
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
      </Section>

      <Section title="Recent scans" count={scans.isSuccess ? recent.length : undefined}>
        {scans.isPending && <Skeleton className="h-48" />}
        {scans.isSuccess && recent.length === 0 && (
          <EmptyState
            compact
            title="No previous scans"
            description="Completed scans appear here."
          />
        )}
        {scans.isSuccess && recent.length > 0 && (
          <RecentScansTable scans={recent} now={now} onOpen={onOpenScan} />
        )}
      </Section>

      <Section
        title="Saved locations"
        count={locations.isSuccess ? locations.data.length : undefined}
      >
        {locations.isPending && <Skeleton className="h-32" />}
        {locations.isError && (
          <ErrorState
            error={toAppError(locations.error)}
            onRetry={() => void locations.refetch()}
            compact
          />
        )}
        {locations.isSuccess && locations.data.length === 0 && (
          <EmptyState
            compact
            title="No saved locations"
            description="Locations you scan are remembered here."
          />
        )}
        {locations.isSuccess && locations.data.length > 0 && (
          <SavedLocationsList
            locations={locations.data}
            now={now}
            onScan={scanSavedLocation}
            onTogglePin={(loc) =>
              updateLocation.mutate({ locationId: loc.locationId, patch: { pinned: !loc.pinned } })
            }
            onRemove={(loc) => removeLocation.mutate(loc.locationId)}
          />
        )}
      </Section>

      <AddLocationDialog
        open={dialog.open}
        initial={dialog.initial}
        onOpenChange={(open) => setDialog((prev) => ({ ...prev, open }))}
      />
      <ImportScanDialog open={importOpen} onOpenChange={setImportOpen} />
    </div>
  );
}
