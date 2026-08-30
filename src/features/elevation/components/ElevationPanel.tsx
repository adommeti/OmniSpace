import { useId, useState } from "react";

import { PermissionState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { toAppError } from "@/lib/tauri";
import type { ElevationTask } from "@/lib/tauri";

import {
  ELEVATION_LIMITS,
  isElevationBusy,
  useCancelElevatedTask,
  useDeniedPaths,
  useElevationCapabilities,
  useElevationTask,
  useStartElevatedScan,
} from "../hooks";
import { DeniedPathsList } from "./DeniedPathsList";
import { ElevateScanDialog } from "./ElevateScanDialog";
import { ElevationTaskBadge } from "./ElevationBadges";

interface ElevationPanelProps {
  scanId: string;
  /** The folder an elevated read would be scoped to. */
  root: string;
  className?: string;
}

/**
 * The whole elevated-rescan affordance, built on the permission state that
 * already documents it (`components/states/permission-state.tsx`: the `action`
 * slot is for "Rescan elevated" precisely because elevation is always explicit
 * and scoped).
 *
 * When the platform cannot elevate, the button stays visible and disabled with
 * the backend's own reason next to it. Hiding it would leave the user with a
 * partial scan and no explanation.
 */
export function ElevationPanel({ scanId, root, className }: ElevationPanelProps) {
  const capabilities = useElevationCapabilities();
  const denied = useDeniedPaths(scanId);
  const start = useStartElevatedScan();
  const cancel = useCancelElevatedTask();
  const [seed, setSeed] = useState<ElevationTask | null>(null);
  const [confirming, setConfirming] = useState(false);
  const reasonId = useId();

  const task = useElevationTask(seed);
  const busy = isElevationBusy(task);
  /** The same task, narrowed: only an active one can be cancelled. */
  const activeTask = busy ? task : null;

  if (capabilities.isPending) {
    return <Skeleton className={className ?? "h-24"} />;
  }

  const caps = capabilities.isError
    ? {
        supported: false,
        reason: toAppError(capabilities.error).message,
        signed: false,
        writeVerbsEnabled: false,
        helperPath: null,
      }
    : capabilities.data;

  const deniedPaths = denied.data ?? [];
  const confirm = () => {
    setConfirming(false);
    start.mutate(
      { scanId, root },
      {
        onSuccess: (started) => setSeed(started),
      },
    );
  };

  const startFailure = start.isError ? toAppError(start.error) : null;

  return (
    <div className={className}>
      <PermissionState
        resource={root}
        description={
          <>
            <span className="block">
              The current account could not read every folder here, so these results are partial.
              Reading them needs administrator rights, granted one folder at a time.
            </span>
            {!caps.supported && caps.reason && (
              <span id={reasonId} className="text-warning-foreground dark:text-warning mt-1 block">
                {caps.reason}
              </span>
            )}
          </>
        }
        action={
          <div className="flex flex-col items-start gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <Button
                size="sm"
                variant="outline"
                disabled={!caps.supported || busy || start.isPending}
                aria-describedby={!caps.supported && caps.reason ? reasonId : undefined}
                onClick={() => setConfirming(true)}
              >
                Rescan elevated…
              </Button>
              {task && <ElevationTaskBadge state={task.state} />}
              {activeTask && (
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={cancel.isPending}
                  onClick={() => cancel.mutate(activeTask.taskId, { onSuccess: setSeed })}
                >
                  Cancel
                </Button>
              )}
            </div>
            {task?.state === "declined" && (
              <p className="text-muted-foreground text-xs" role="status">
                The prompt was declined, so nothing was read with administrator rights. The scan is
                unchanged and you can ask again.
              </p>
            )}
            {task?.state === "cancelled" && (
              <p className="text-muted-foreground text-xs" role="status">
                You stopped the elevated scan before it finished. You can run it again.
              </p>
            )}
            {task?.state === "completed" && (
              <p className="text-muted-foreground text-xs" role="status">
                Read {task.entriesSeen.toLocaleString()} entries under this folder with
                administrator rights.
              </p>
            )}
            {task?.state === "failed" && task.failure && (
              <p className="text-destructive text-xs" role="alert">
                {task.failure.message}
              </p>
            )}
            {startFailure && (
              <p className="text-destructive text-xs" role="alert">
                {startFailure.message}
              </p>
            )}
          </div>
        }
      />
      {deniedPaths.length > 0 && (
        <div className="mt-2">
          <DeniedPathsList
            paths={deniedPaths.slice(0, ELEVATION_LIMITS.display)}
            total={deniedPaths.length}
          />
        </div>
      )}
      <ElevateScanDialog
        open={confirming}
        onOpenChange={setConfirming}
        root={root}
        deniedCount={deniedPaths.length}
        capabilities={caps}
        pending={start.isPending}
        onConfirm={confirm}
      />
    </div>
  );
}
