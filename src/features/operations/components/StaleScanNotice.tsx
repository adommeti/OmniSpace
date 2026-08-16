import { RefreshCw } from "lucide-react";

import { Button } from "@/components/ui/button";
import { useAppSettings } from "@/features/settings/hooks";
import { useStartScans } from "@/features/scans/hooks";
import { formatDateTime } from "@/lib/formatting/date";
import { scanOptionsForProfile } from "@/lib/scan-profiles";
import type { ScanSummary } from "@/lib/tauri";

/**
 * Shown when a file operation changed something this scan indexed
 * (PRD FR-906 step 9). The results stay readable — they are simply no longer a
 * description of the disk — so this offers a rescan rather than hiding them.
 */
export function StaleScanNotice({ scan }: { scan: ScanSummary }) {
  const settings = useAppSettings();
  const start = useStartScans();

  if (!scan.staleAt) return null;

  const defaults = settings.data?.scanDefaults;

  return (
    <div
      role="status"
      className="border-warning/40 bg-warning/10 flex flex-wrap items-center gap-2 rounded-md border px-3 py-2 text-sm"
    >
      <span className="min-w-0 flex-1">
        These results are out of date: a file operation changed this tree on{" "}
        {formatDateTime(scan.staleAt)}.
      </span>
      <Button
        variant="outline"
        size="sm"
        className="h-7"
        disabled={!defaults || start.isPending}
        onClick={() => {
          if (!defaults) return;
          start.mutate({
            targets: [
              {
                displayPath: scan.displayPath,
                targetKind: scan.targetKind,
                displayName: scan.displayName,
                saveLocation: false,
              },
            ],
            options: scanOptionsForProfile(scan.profile, defaults),
          });
        }}
      >
        <RefreshCw aria-hidden="true" /> Rescan
      </Button>
    </div>
  );
}
