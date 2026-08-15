import { Loader2 } from "lucide-react";
import { useId, useState } from "react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { NativeSelect } from "@/components/ui/native-select";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import {
  PERFORMANCE_PRESET_LABELS,
  REPARSE_POLICY_LABELS,
  SCAN_PROFILE_DESCRIPTORS,
} from "@/lib/scan-profiles";
import type { AppSettings, PerformancePreset, ReparsePolicy, ScanProfileId } from "@/lib/tauri";
import { PERFORMANCE_PRESETS, REPARSE_POLICIES, SCAN_PROFILES, toAppError } from "@/lib/tauri";
import { parseExclusions } from "@/lib/validation/paths";

import { useAppSettings, useUpdateAppSettings } from "../hooks";

/** Scan defaults (PRD FR-1300 "Scan defaults" + "Exclusions"). Non-secret only. */
export function ScanDefaultsCard() {
  const settings = useAppSettings();
  const update = useUpdateAppSettings();
  const id = useId();
  // `null` = no local edits; mirror whatever the backend last returned.
  const [edits, setEdits] = useState<AppSettings["scanDefaults"] | null>(null);
  const [exclusionEdits, setExclusionEdits] = useState<string | null>(null);
  const draft = edits ?? settings.data?.scanDefaults ?? null;
  const setDraft = (next: AppSettings["scanDefaults"]) => setEdits(next);
  const exclusionsText = exclusionEdits ?? draft?.exclusions.join("\n") ?? "";
  const setExclusionsText = (text: string) => setExclusionEdits(text);

  const exclusions = parseExclusions(exclusionsText);
  const dirty =
    settings.data !== undefined &&
    draft !== null &&
    JSON.stringify({ ...draft, exclusions: exclusions.values }) !==
      JSON.stringify(settings.data.scanDefaults);

  const save = () => {
    if (!settings.data || !draft || exclusions.errors.length > 0) return;
    update.mutate(
      { ...settings.data, scanDefaults: { ...draft, exclusions: exclusions.values } },
      {
        onSuccess: () => {
          setEdits(null);
          setExclusionEdits(null);
        },
      },
    );
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>Scan defaults</CardTitle>
        <CardDescription>
          Pre-filled when you add a location. Each scan can still override them.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4 text-sm">
        {settings.isPending && <Skeleton className="h-40" aria-label="Loading scan defaults" />}
        {settings.isError && (
          <ErrorState
            compact
            error={toAppError(settings.error)}
            onRetry={() => void settings.refetch()}
          />
        )}
        {draft && (
          <>
            <div className="grid gap-4 md:grid-cols-2">
              <div className="flex flex-col gap-1.5">
                <Label htmlFor={`${id}-profile`}>Default profile</Label>
                <NativeSelect
                  id={`${id}-profile`}
                  value={draft.profile}
                  onChange={(e) => setDraft({ ...draft, profile: e.target.value as ScanProfileId })}
                >
                  {SCAN_PROFILES.map((p) => (
                    <option key={p} value={p}>
                      {SCAN_PROFILE_DESCRIPTORS[p].label}
                    </option>
                  ))}
                </NativeSelect>
                <p className="text-muted-foreground text-xs">
                  {SCAN_PROFILE_DESCRIPTORS[draft.profile].description}
                </p>
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor={`${id}-reparse`}>Reparse points and links</Label>
                <NativeSelect
                  id={`${id}-reparse`}
                  value={draft.reparsePolicy}
                  onChange={(e) =>
                    setDraft({ ...draft, reparsePolicy: e.target.value as ReparsePolicy })
                  }
                >
                  {REPARSE_POLICIES.map((p) => (
                    <option key={p} value={p}>
                      {REPARSE_POLICY_LABELS[p].label}
                    </option>
                  ))}
                </NativeSelect>
                <p className="text-muted-foreground text-xs">
                  {REPARSE_POLICY_LABELS[draft.reparsePolicy].description}
                </p>
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor={`${id}-preset`}>Performance preset</Label>
                <NativeSelect
                  id={`${id}-preset`}
                  value={draft.performancePreset}
                  onChange={(e) =>
                    setDraft({ ...draft, performancePreset: e.target.value as PerformancePreset })
                  }
                >
                  {PERFORMANCE_PRESETS.map((p) => (
                    <option key={p} value={p}>
                      {PERFORMANCE_PRESET_LABELS[p].label}
                    </option>
                  ))}
                </NativeSelect>
              </div>
              <div className="flex flex-col gap-3 pt-1">
                <div className="flex items-center justify-between gap-3">
                  <Label htmlFor={`${id}-owner`}>Owner enrichment by default</Label>
                  <Switch
                    id={`${id}-owner`}
                    checked={draft.collectOwner}
                    onCheckedChange={(v) => setDraft({ ...draft, collectOwner: v })}
                  />
                </div>
                <div className="flex items-center gap-2">
                  <Checkbox
                    id={`${id}-remember`}
                    checked={draft.rememberLocations}
                    onCheckedChange={(v) => setDraft({ ...draft, rememberLocations: v === true })}
                  />
                  <Label htmlFor={`${id}-remember`}>Remember new locations by default</Label>
                </div>
              </div>
            </div>
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${id}-exclusions`}>Default exclusions</Label>
              <Textarea
                id={`${id}-exclusions`}
                value={exclusionsText}
                onChange={(e) => setExclusionsText(e.target.value)}
                rows={3}
                spellCheck={false}
                placeholder={"One path prefix or pattern per line"}
                aria-invalid={exclusions.errors.length > 0 || undefined}
                aria-describedby={`${id}-exclusions-help`}
              />
              <div id={`${id}-exclusions-help`} className="text-xs" aria-live="polite">
                {exclusions.errors.length > 0 ? (
                  <ul className="text-destructive list-disc pl-4">
                    {exclusions.errors.map((err) => (
                      <li key={err}>{err}</li>
                    ))}
                  </ul>
                ) : (
                  <span className="text-muted-foreground">Applied to every new scan.</span>
                )}
              </div>
            </div>
            {update.isError && (
              <ErrorState compact error={toAppError(update.error)} onRetry={save} />
            )}
            <div className="flex items-center justify-end gap-2">
              <span className="text-muted-foreground text-xs" role="status">
                {update.isSuccess && !dirty ? "Saved" : dirty ? "Unsaved changes" : ""}
              </span>
              <Button
                onClick={save}
                disabled={!dirty || update.isPending || exclusions.errors.length > 0}
              >
                {update.isPending && <Loader2 className="animate-spin" aria-hidden="true" />}
                Save scan defaults
              </Button>
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
