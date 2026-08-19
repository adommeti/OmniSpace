import { useScanDiagnostics, useScans } from "@/features/scans";
import { ResourcePanel } from "@/features/scans";

import { DiagnosticExportCard } from "./components/DiagnosticExportCard";
import { ScanErrorsCard } from "./components/ScanErrorsCard";
import { SystemInfoCard } from "./components/SystemInfoCard";

/**
 * Diagnostics screen (PRD FR-1400).
 *
 * Placement note: the specs disagree about where this lives. UX_SPEC.md §4 puts
 * "diagnostics/help" in the Home header, PRD.md §FR-1300 lists Diagnostics as a
 * Settings section, and UX_SPEC.md §2's primary navigation names neither. It is
 * a secondary rail item beside Settings here, which satisfies both readings
 * without inventing a third place to look. ADR-016 records the divergence.
 *
 * Everything on this page is data the user already owns about their own
 * machine, so nothing is redacted for display. Redaction is a property of the
 * *exported bundle* only -- see `DiagnosticExportCard`.
 */
export function DiagnosticsPage() {
  const scans = useScans();
  // Poll only while something is actually running, matching HomePage and
  // ScansPage. An idle diagnostics screen must not hold a 2s timer open.
  const active = (scans.data ?? []).some(
    (s) => s.state === "running" || s.state === "queued" || s.state === "paused",
  );
  const diagnostics = useScanDiagnostics(active);

  return (
    <div className="mx-auto grid max-w-5xl gap-4 lg:grid-cols-2">
      <div className="lg:col-span-2">
        <SystemInfoCard
          diagnostics={diagnostics.data}
          isPending={diagnostics.isPending}
          error={diagnostics.isError ? diagnostics.error : undefined}
          onRetry={() => void diagnostics.refetch()}
        />
      </div>
      <div className="lg:col-span-2">
        <ResourcePanel
          diagnostics={diagnostics.data}
          isPending={diagnostics.isPending}
          error={diagnostics.isError ? diagnostics.error : undefined}
          onRetry={() => void diagnostics.refetch()}
        />
      </div>
      <ScanErrorsCard />
      <DiagnosticExportCard />
    </div>
  );
}
