import { useMutation, useQuery } from "@tanstack/react-query";
import { useState } from "react";

import { ErrorState } from "@/components/states";
import { StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { useScans } from "@/features/scans/hooks";
import {
  checkForUpdate,
  installUpdate,
  isActiveScan,
  isBackendAvailable,
  toAppError,
} from "@/lib/tauri";
import type { UpdateProgress } from "@/lib/tauri";

const updateQueryKey = ["app", "update"] as const;

function formatBytes(bytes: number): string {
  const units = ["B", "KiB", "MiB", "GiB"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

function progressLabel({ downloaded, total }: UpdateProgress): string {
  if (total === undefined) return `Downloaded ${formatBytes(downloaded)}`;
  const percent = Math.min(100, Math.round((downloaded / total) * 100));
  return `Downloading ${percent}% (${formatBytes(downloaded)} of ${formatBytes(total)})`;
}

export function UpdatesCard() {
  const [progress, setProgress] = useState<UpdateProgress>();
  const [installed, setInstalled] = useState(false);

  // Checking is explicit rather than automatic. A storage tool that reaches the
  // network on launch without being asked is a support conversation nobody
  // wants to have, and the AI analyst is already the only outbound traffic.
  const check = useQuery({
    queryKey: updateQueryKey,
    queryFn: checkForUpdate,
    enabled: false,
    retry: false,
  });

  const install = useMutation({
    mutationFn: () => installUpdate(setProgress),
    onSuccess: () => setInstalled(true),
  });

  // Installing runs the machine-wide installer, which terminates this process
  // rather than asking it to exit. A scan in flight therefore never reaches
  // the shutdown path that flushes its partial state, and comes back as
  // interrupted. Cheaper to refuse than to explain afterwards.
  const scans = useScans();
  const activeScans = (scans.data ?? []).filter((scan) => isActiveScan(scan)).length;

  const update = check.data;

  return (
    <Card>
      <CardHeader>
        <CardTitle>Updates</CardTitle>
        <CardDescription>Checked only when you ask. Nothing is downloaded first.</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3 text-sm">
        {!isBackendAvailable() && (
          <p role="status" className="text-muted-foreground">
            Browser preview — there is nothing here to update.
          </p>
        )}

        {isBackendAvailable() && (
          <>
            {installed ? (
              <p role="status">
                <StatusBadge tone="success">Installed</StatusBadge>{" "}
                <span className="ml-1">Reopen OmniSpace AI to use the new version.</span>
              </p>
            ) : (
              <div className="flex flex-wrap items-center gap-3">
                <Button
                  onClick={() => void check.refetch()}
                  disabled={check.isFetching || install.isPending}
                >
                  {check.isFetching ? "Checking…" : "Check for updates"}
                </Button>
                {update && (
                  <Button
                    variant="secondary"
                    onClick={() => install.mutate()}
                    disabled={install.isPending || activeScans > 0}
                  >
                    {install.isPending ? "Installing…" : `Install ${update.version}`}
                  </Button>
                )}
              </div>
            )}

            {check.isFetched && !check.isFetching && !update && !check.isError && (
              <p role="status" className="text-muted-foreground">
                OmniSpace AI is up to date.
              </p>
            )}

            {update && !installed && (
              <div className="flex flex-col gap-1">
                <p>
                  Version <strong>{update.version}</strong> is available. You are on{" "}
                  {update.currentVersion}.
                </p>
                {update.notes && (
                  <p className="text-muted-foreground whitespace-pre-line">{update.notes}</p>
                )}
                {/* A per-machine install cannot be replaced without consent. */}
                <p className="text-muted-foreground">
                  Installing requires administrator approval. OmniSpace AI closes and reopens on the
                  new version.
                </p>
                {activeScans > 0 && (
                  <p role="status" className="font-medium">
                    {activeScans === 1 ? "A scan is" : `${activeScans} scans are`} still running.
                    Finish or cancel {activeScans === 1 ? "it" : "them"} before updating — an update
                    replaces the running application, and a scan interrupted that way is recovered
                    as incomplete.
                  </p>
                )}
              </div>
            )}

            {install.isPending && progress && (
              <p role="status" className="text-muted-foreground">
                {progressLabel(progress)}
              </p>
            )}

            {check.isError && (
              <ErrorState
                compact
                error={toAppError(check.error)}
                onRetry={() => void check.refetch()}
              />
            )}
            {install.isError && <ErrorState compact error={toAppError(install.error)} />}
          </>
        )}
      </CardContent>
    </Card>
  );
}
