import { useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { NativeSelect } from "@/components/ui/native-select";
import { Skeleton } from "@/components/ui/skeleton";
import { useBackend } from "@/lib/backend";
import { formatCount } from "@/lib/formatting/number";
import { toAppError } from "@/lib/tauri";

/** Rows shown here; the export samples its own, larger page per scan. */
const ERROR_LIMIT = 25;

/**
 * "Errors by path and code" (PRD FR-1400) for the scan the user picks.
 *
 * This is the in-app view, so paths are shown as they are: the user is looking
 * at their own machine (ADR-014 decision 5). Redaction is a property of the
 * exported file, not of this screen.
 */
export function ScanErrorsCard() {
  const backend = useBackend();
  const [selected, setSelected] = useState<string | null>(null);

  const scans = useQuery({
    queryKey: ["diagnostics", "scans-with-errors"],
    queryFn: () => backend.listScans(),
    select: (all) => all.filter((scan) => scan.errorCount > 0),
  });

  const scanId = selected ?? scans.data?.[0]?.scanId ?? null;
  const scanName = scans.data?.find((s) => s.scanId === scanId)?.displayName ?? "this scan";

  const errors = useQuery({
    queryKey: ["diagnostics", "errors", scanId],
    queryFn: () =>
      backend.getScanErrors({ scanId: scanId ?? "", page: { offset: 0, limit: ERROR_LIMIT } }),
    enabled: scanId !== null,
  });

  return (
    <Card className="lg:col-span-2">
      <CardHeader>
        <CardTitle>Scan errors</CardTitle>
        <CardDescription>
          What a scan could not read, and why. These rows are what an exported bundle carries as
          &ldquo;errors by path and code&rdquo;.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3 text-sm">
        {scans.isPending && <Skeleton className="h-24" aria-label="Loading scans" />}
        {scans.isError && (
          <ErrorState
            compact
            error={toAppError(scans.error)}
            onRetry={() => void scans.refetch()}
          />
        )}

        {scans.isSuccess && scans.data.length === 0 && (
          <EmptyState
            compact
            title="No scan has recorded an error"
            description="Errors appear here when a scan cannot read a folder or a file."
          />
        )}

        {scans.isSuccess && scans.data.length > 0 && (
          <>
            <div className="flex flex-col gap-1.5 sm:max-w-sm">
              <Label htmlFor="diagnostics-scan">Scan</Label>
              <NativeSelect
                id="diagnostics-scan"
                value={scanId ?? ""}
                onChange={(event) => setSelected(event.target.value)}
              >
                {scans.data.map((scan) => (
                  <option key={scan.scanId} value={scan.scanId}>
                    {scan.displayName} — {formatCount(scan.errorCount)} error
                    {scan.errorCount === 1 ? "" : "s"}
                  </option>
                ))}
              </NativeSelect>
            </div>

            {errors.isPending && <Skeleton className="h-32" aria-label="Loading scan errors" />}
            {errors.isError && (
              <ErrorState
                compact
                error={toAppError(errors.error)}
                onRetry={() => void errors.refetch()}
              />
            )}
            {errors.isSuccess && (
              <div className="flex flex-col gap-2">
                {/*
                  A one-line summary, not the table: the table can be up to
                  ERROR_LIMIT rows x 4 columns, and wrapping all of it in the
                  live region meant switching scans re-read the entire grid
                  aloud on every selection change (UX_SPEC §16 — status must
                  announce "without excessive screen-reader chatter").
                */}
                <p aria-live="polite" className="text-muted-foreground text-xs">
                  {errors.data.items.length === 0
                    ? `No errors shown for ${scanName}`
                    : typeof errors.data.total === "number" && errors.data.total > ERROR_LIMIT
                      ? `Showing ${formatCount(ERROR_LIMIT)} of ${formatCount(errors.data.total)} errors for ${scanName}`
                      : `Showing ${formatCount(errors.data.items.length)} error${errors.data.items.length === 1 ? "" : "s"} for ${scanName}`}
                </p>
                <div className="overflow-x-auto">
                  <table className="w-full min-w-[36rem] text-left text-xs">
                    <caption className="sr-only">
                      Errors recorded by the selected scan, newest first
                    </caption>
                    <thead className="text-muted-foreground">
                      <tr>
                        <th scope="col" className="py-1 pr-3 font-medium">
                          Path
                        </th>
                        <th scope="col" className="py-1 pr-3 font-medium">
                          Phase
                        </th>
                        <th scope="col" className="py-1 pr-3 font-medium">
                          Code
                        </th>
                        <th scope="col" className="py-1 font-medium">
                          Message
                        </th>
                      </tr>
                    </thead>
                    <tbody>
                      {errors.data.items.map((entry) => (
                        <tr key={entry.errorId} className="border-t align-top">
                          <td className="max-w-[18rem] py-1.5 pr-3 font-mono break-all">
                            {entry.path}
                          </td>
                          <td className="py-1.5 pr-3">{entry.phase}</td>
                          <td className="py-1.5 pr-3 tabular-nums">{entry.osCode ?? "—"}</td>
                          <td className="py-1.5">{entry.message}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </div>
            )}
          </>
        )}
      </CardContent>
    </Card>
  );
}
