import { Loader2 } from "lucide-react";
import { useId, useState } from "react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import type { PerformanceSettings } from "@/lib/tauri";
import { PERFORMANCE_LIMITS, toAppError } from "@/lib/tauri";

import { useAppSettings, useUpdateAppSettings } from "../hooks";

const FIELDS: { key: keyof PerformanceSettings; label: string; hint: string }[] = [
  { key: "globalScanConcurrency", label: "Concurrent scans", hint: "Additional scans queue." },
  { key: "metadataWorkers", label: "Metadata workers per scan", hint: "Enumeration threads." },
  { key: "ownerWorkers", label: "Owner workers", hint: "SID lookups run in the background." },
  {
    key: "localHashWorkers",
    label: "Local hash workers",
    hint: "Duplicate detection on local disks.",
  },
  { key: "networkHashWorkers", label: "Network hash workers", hint: "Keep low for SMB shares." },
];

/** Worker budgets (PRD FR-1300 "Performance"). Values are clamped by the backend. */
export function PerformanceCard() {
  const settings = useAppSettings();
  const update = useUpdateAppSettings();
  const id = useId();
  // `null` = no local edits; mirror whatever the backend last returned.
  const [edits, setEdits] = useState<PerformanceSettings | null>(null);
  const draft = edits ?? settings.data?.performance ?? null;
  const setDraft = (next: PerformanceSettings) => setEdits(next);

  const errors = draft
    ? FIELDS.filter(({ key }) => {
        const { min, max } = PERFORMANCE_LIMITS[key];
        const v = draft[key];
        return !Number.isInteger(v) || v < min || v > max;
      }).map(({ key }) => key)
    : [];
  const dirty =
    settings.data !== undefined &&
    draft !== null &&
    JSON.stringify(draft) !== JSON.stringify(settings.data.performance);

  const save = () => {
    if (!settings.data || !draft || errors.length > 0) return;
    update.mutate({ ...settings.data, performance: draft }, { onSuccess: () => setEdits(null) });
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>Performance</CardTitle>
        <CardDescription>Worker budgets shared by every scan on this machine.</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4 text-sm">
        {settings.isPending && (
          <Skeleton className="h-40" aria-label="Loading performance settings" />
        )}
        {settings.isError && (
          <ErrorState
            compact
            error={toAppError(settings.error)}
            onRetry={() => void settings.refetch()}
          />
        )}
        {draft && (
          <>
            <div className="grid gap-3 sm:grid-cols-2">
              {FIELDS.map(({ key, label, hint }) => {
                const { min, max } = PERFORMANCE_LIMITS[key];
                const invalid = errors.includes(key);
                return (
                  <div key={key} className="flex flex-col gap-1">
                    <Label htmlFor={`${id}-${key}`}>{label}</Label>
                    <Input
                      id={`${id}-${key}`}
                      type="number"
                      inputMode="numeric"
                      min={min}
                      max={max}
                      value={draft[key]}
                      onChange={(e) => setDraft({ ...draft, [key]: Number(e.target.value) })}
                      aria-invalid={invalid || undefined}
                      aria-describedby={`${id}-${key}-hint`}
                      className="max-w-32 tabular-nums"
                    />
                    <p
                      id={`${id}-${key}-hint`}
                      className={
                        invalid ? "text-destructive text-xs" : "text-muted-foreground text-xs"
                      }
                    >
                      {invalid
                        ? `Enter a whole number from ${min} to ${max}.`
                        : `${hint} (${min}–${max})`}
                    </p>
                  </div>
                );
              })}
            </div>
            {update.isError && (
              <ErrorState compact error={toAppError(update.error)} onRetry={save} />
            )}
            <div className="flex items-center justify-end gap-2">
              <span className="text-muted-foreground text-xs" role="status">
                {update.isSuccess && !dirty ? "Saved" : dirty ? "Unsaved changes" : ""}
              </span>
              <Button onClick={save} disabled={!dirty || update.isPending || errors.length > 0}>
                {update.isPending && <Loader2 className="animate-spin" aria-hidden="true" />}
                Save performance
              </Button>
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
