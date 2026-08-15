import { AlertTriangle, CheckCircle2, Loader2 } from "lucide-react";
import { useState } from "react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Skeleton } from "@/components/ui/skeleton";
import { useStartScans } from "@/features/scans/hooks";
import { useAppSettings } from "@/features/settings/hooks";
import { scanOptionsForProfile } from "@/lib/scan-profiles";
import type { ScanOptions, ScanProfileId, StartScansResponse, StartedScan } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { parseExclusions } from "@/lib/validation/paths";

import { ChooseLocationsStep } from "./add-location/ChooseLocationsStep";
import { ScanOptionsStep } from "./add-location/ScanOptionsStep";
import type { SelectedTarget } from "./add-location/selection";

export type { SelectedTarget } from "./add-location/selection";

export interface AddLocationInitial {
  targets: SelectedTarget[];
  profile?: ScanProfileId;
  exclusions?: string[];
}

interface AddLocationDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** Preselected targets (e.g. "Scan" on a saved location) — opens on the options step. */
  initial?: AddLocationInitial;
  onStarted?: (started: StartedScan[]) => void;
}

type Step = "choose" | "options" | "result";

export function AddLocationDialog({
  open,
  onOpenChange,
  initial,
  onStarted,
}: AddLocationDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="flex max-h-[min(85vh,760px)] w-[calc(100vw-2rem)] max-w-3xl flex-col gap-0 p-0"
        onOpenAutoFocus={(e) => e.preventDefault()}
      >
        {open && (
          <AddLocationFlow
            initial={initial}
            onClose={() => onOpenChange(false)}
            onStarted={onStarted}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

function AddLocationFlow({
  initial,
  onClose,
  onStarted,
}: {
  initial?: AddLocationInitial;
  onClose: () => void;
  onStarted?: (started: StartedScan[]) => void;
}) {
  const settings = useAppSettings();
  const start = useStartScans();
  const [step, setStep] = useState<Step>(
    initial && initial.targets.length > 0 ? "options" : "choose",
  );
  const [selected, setSelected] = useState<SelectedTarget[]>(initial?.targets ?? []);
  const [options, setOptions] = useState<ScanOptions | null>(null);
  const [exclusionsText, setExclusionsText] = useState<string | null>(null);
  const [remember, setRemember] = useState<boolean | null>(null);
  const [result, setResult] = useState<StartScansResponse | null>(null);

  const defaults = settings.data?.scanDefaults;
  // Resolve option state lazily once settings arrive; user edits win afterwards.
  const resolvedOptions =
    options ??
    (defaults ? scanOptionsForProfile(initial?.profile ?? defaults.profile, defaults) : null);
  const resolvedExclusionsText =
    exclusionsText ?? (initial?.exclusions ?? defaults?.exclusions ?? []).join("\n");
  const resolvedRemember = remember ?? defaults?.rememberLocations ?? true;
  const exclusions = parseExclusions(resolvedExclusionsText);

  const stepNumber = step === "choose" ? 1 : 2;
  const canStart =
    resolvedOptions !== null &&
    selected.length > 0 &&
    exclusions.errors.length === 0 &&
    !start.isPending;

  const submit = () => {
    if (!resolvedOptions || !canStart) return;
    start.mutate(
      {
        targets: selected.map((t) => ({
          displayPath: t.displayPath,
          targetKind: t.targetKind,
          displayName: t.displayName,
          saveLocation: resolvedRemember,
        })),
        options: { ...resolvedOptions, exclusions: exclusions.values },
      },
      {
        onSuccess: (response) => {
          if (response.rejected.length === 0) {
            onStarted?.(response.started);
            onClose();
            return;
          }
          onStarted?.(response.started);
          setResult(response);
          setStep("result");
        },
      },
    );
  };

  return (
    <>
      <DialogHeader className="border-b px-5 pt-5 pb-3">
        <DialogTitle>{step === "result" ? "Scan results" : "Add location"}</DialogTitle>
        <DialogDescription>
          {step === "choose" && "Step 1 of 2 — choose drives, mapped drives or UNC paths to scan."}
          {step === "options" && "Step 2 of 2 — pick a scan profile and options, then start."}
          {step === "result" && "Some locations could not be started."}
        </DialogDescription>
        {step !== "result" && (
          <ol className="mt-1 flex gap-2 text-xs" aria-label="Progress">
            {(["Choose locations", "Scan options"] as const).map((label, i) => (
              <li
                key={label}
                aria-current={stepNumber === i + 1 ? "step" : undefined}
                className="flex items-center gap-1.5"
              >
                <span
                  className={
                    stepNumber === i + 1
                      ? "bg-primary text-primary-foreground inline-flex size-4 items-center justify-center rounded-full text-[10px] font-semibold"
                      : "bg-muted text-muted-foreground inline-flex size-4 items-center justify-center rounded-full text-[10px] font-semibold"
                  }
                  aria-hidden="true"
                >
                  {i + 1}
                </span>
                <span className={stepNumber === i + 1 ? "font-medium" : "text-muted-foreground"}>
                  {label}
                </span>
              </li>
            ))}
          </ol>
        )}
      </DialogHeader>

      <div className="min-h-0 flex-1 overflow-y-auto px-5 py-4">
        {step === "choose" && <ChooseLocationsStep selected={selected} onChange={setSelected} />}
        {step === "options" && (
          <>
            {settings.isPending && <Skeleton className="h-48" aria-label="Loading scan defaults" />}
            {settings.isError && (
              <ErrorState
                compact
                error={toAppError(settings.error)}
                onRetry={() => void settings.refetch()}
              />
            )}
            {defaults && resolvedOptions && (
              <ScanOptionsStep
                options={resolvedOptions}
                onChange={setOptions}
                defaults={defaults}
                exclusionsText={resolvedExclusionsText}
                onExclusionsTextChange={setExclusionsText}
                exclusionErrors={exclusions.errors}
                remember={resolvedRemember}
                onRememberChange={setRemember}
                targetCount={selected.length}
              />
            )}
            {start.isError && (
              <div className="mt-4">
                <ErrorState compact error={toAppError(start.error)} onRetry={submit} />
              </div>
            )}
          </>
        )}
        {step === "result" && result && <StartResult result={result} />}
      </div>

      <DialogFooter className="items-center border-t px-5 py-3">
        {step === "choose" && (
          <>
            <span className="text-muted-foreground mr-auto text-xs" aria-live="polite">
              {selected.length === 0
                ? "Nothing selected"
                : `${selected.length} location${selected.length === 1 ? "" : "s"} selected`}
            </span>
            <Button variant="ghost" onClick={onClose}>
              Cancel
            </Button>
            <Button onClick={() => setStep("options")} disabled={selected.length === 0}>
              Next
            </Button>
          </>
        )}
        {step === "options" && (
          <>
            <Button variant="ghost" onClick={() => setStep("choose")} disabled={start.isPending}>
              Back
            </Button>
            <Button onClick={submit} disabled={!canStart}>
              {start.isPending && <Loader2 className="animate-spin" aria-hidden="true" />}
              {start.isPending
                ? "Starting…"
                : selected.length > 1
                  ? `Start ${selected.length} scans`
                  : "Start scan"}
            </Button>
          </>
        )}
        {step === "result" && (
          <>
            <Button
              variant="ghost"
              onClick={() => {
                // Keep only the rejected targets so the user can fix them.
                const rejectedPaths = new Set(
                  result?.rejected.map((r) => r.displayPath.toLowerCase()) ?? [],
                );
                setSelected((prev) =>
                  prev.filter((t) => rejectedPaths.has(t.displayPath.toLowerCase())),
                );
                setResult(null);
                setStep("choose");
              }}
            >
              Fix locations
            </Button>
            <Button onClick={onClose}>Done</Button>
          </>
        )}
      </DialogFooter>
    </>
  );
}

function StartResult({ result }: { result: StartScansResponse }) {
  return (
    <div className="flex flex-col gap-4" role="status">
      {result.started.length > 0 && (
        <div className="flex items-start gap-2 text-sm">
          <CheckCircle2 className="text-success mt-0.5 size-4 shrink-0" aria-hidden="true" />
          <div>
            <p className="font-medium">
              {result.started.length} scan{result.started.length === 1 ? "" : "s"} started
            </p>
            <ul className="text-muted-foreground font-mono text-xs">
              {result.started.map((s) => (
                <li key={s.scanId}>{s.displayPath}</li>
              ))}
            </ul>
          </div>
        </div>
      )}
      <div className="flex items-start gap-2 text-sm">
        <AlertTriangle
          className="text-warning-foreground dark:text-warning mt-0.5 size-4 shrink-0"
          aria-hidden="true"
        />
        <div className="min-w-0 flex-1">
          <p className="font-medium">
            {result.rejected.length} location{result.rejected.length === 1 ? "" : "s"} not started
          </p>
          <ul className="mt-1 flex flex-col gap-2">
            {result.rejected.map((r) => (
              <li key={r.displayPath} className="rounded-md border p-2">
                <div className="truncate font-mono text-xs" title={r.displayPath}>
                  {r.displayPath}
                </div>
                <div className="text-muted-foreground text-xs">
                  {r.error.message}
                  {r.error.details ? ` ${r.error.details}` : ""}
                  {r.error.osCode !== undefined ? ` (Win32 ${r.error.osCode})` : ""}
                </div>
              </li>
            ))}
          </ul>
        </div>
      </div>
    </div>
  );
}
