import { ChevronRight } from "lucide-react";
import { useId, useState } from "react";

import { Checkbox } from "@/components/ui/checkbox";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Label } from "@/components/ui/label";
import { NativeSelect } from "@/components/ui/native-select";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Switch } from "@/components/ui/switch";
import { Textarea } from "@/components/ui/textarea";
import {
  PERFORMANCE_PRESET_LABELS,
  REPARSE_POLICY_LABELS,
  SCAN_PROFILE_DESCRIPTORS,
  scanOptionsForProfile,
} from "@/lib/scan-profiles";
import type {
  PerformancePreset,
  ReparsePolicy,
  ScanDefaultSettings,
  ScanOptions,
  ScanProfileId,
} from "@/lib/tauri";
import { PERFORMANCE_PRESETS, REPARSE_POLICIES, SCAN_PROFILES } from "@/lib/tauri";
import { cn } from "@/lib/utils";

interface ScanOptionsStepProps {
  options: ScanOptions;
  onChange: (next: ScanOptions) => void;
  defaults: ScanDefaultSettings;
  exclusionsText: string;
  onExclusionsTextChange: (text: string) => void;
  exclusionErrors: string[];
  remember: boolean;
  onRememberChange: (remember: boolean) => void;
  targetCount: number;
}

const CUSTOM_TOGGLES: {
  key: keyof Pick<
    ScanOptions,
    "collectAllocatedSize" | "collectReparseMetadata" | "collectFileIdentity"
  >;
  label: string;
  description: string;
}[] = [
  {
    key: "collectAllocatedSize",
    label: "Allocated size",
    description: "Size on disk, including compression and sparse regions where reported.",
  },
  {
    key: "collectReparseMetadata",
    label: "Reparse metadata",
    description: "Junction, symlink and mount-point tags for link-aware totals.",
  },
  {
    key: "collectFileIdentity",
    label: "File identity",
    description: "Volume/file IDs and link counts to recognise hard links.",
  },
];

export function ScanOptionsStep({
  options,
  onChange,
  defaults,
  exclusionsText,
  onExclusionsTextChange,
  exclusionErrors,
  remember,
  onRememberChange,
  targetCount,
}: ScanOptionsStepProps) {
  const id = useId();
  const [advancedOpen, setAdvancedOpen] = useState(
    options.reparsePolicy !== "never" || exclusionsText.trim().length > 0,
  );

  const setProfile = (profile: ScanProfileId) =>
    onChange(scanOptionsForProfile(profile, defaults, options));

  return (
    <div className="flex flex-col gap-5">
      <fieldset className="flex flex-col gap-2">
        <legend className="text-muted-foreground mb-2 text-xs font-semibold tracking-wide uppercase">
          Scan profile
        </legend>
        <RadioGroup
          value={options.profile}
          onValueChange={(v) => setProfile(v as ScanProfileId)}
          className="grid grid-cols-2 gap-2 md:grid-cols-4"
          aria-label="Scan profile"
        >
          {SCAN_PROFILES.map((profileId) => {
            const profile = SCAN_PROFILE_DESCRIPTORS[profileId];
            const itemId = `${id}-profile-${profileId}`;
            return (
              <Label
                key={profileId}
                htmlFor={itemId}
                className={cn(
                  "bg-card has-[[data-state=checked]]:border-primary has-[[data-state=checked]]:ring-primary/20 flex cursor-pointer items-start gap-2.5 rounded-lg border p-3 font-normal has-[[data-state=checked]]:ring-2",
                )}
              >
                <RadioGroupItem id={itemId} value={profileId} className="mt-0.5" />
                <span className="flex min-w-0 flex-col gap-1">
                  <span className="text-sm font-medium">{profile.label}</span>
                  <span className="text-muted-foreground text-xs leading-snug">
                    {profile.description}
                  </span>
                </span>
              </Label>
            );
          })}
        </RadioGroup>
      </fieldset>

      <div className="flex items-start justify-between gap-4 rounded-lg border p-3">
        <div className="flex flex-col gap-0.5">
          <Label htmlFor={`${id}-owner`}>Owner enrichment</Label>
          <p className="text-muted-foreground text-xs">
            Resolve the owner SID of each object after enumeration. Default on for Admin; may need
            elevation on some folders.
          </p>
        </div>
        <Switch
          id={`${id}-owner`}
          checked={options.collectOwner}
          onCheckedChange={(checked) => onChange({ ...options, collectOwner: checked })}
        />
      </div>

      {options.profile === "custom" && (
        <fieldset className="flex flex-col gap-2 rounded-lg border p-3">
          <legend className="px-1 text-sm font-medium">Metadata to collect</legend>
          {CUSTOM_TOGGLES.map((toggle) => (
            <div key={toggle.key} className="flex items-start gap-2.5">
              <Checkbox
                id={`${id}-${toggle.key}`}
                checked={options[toggle.key]}
                onCheckedChange={(v) => onChange({ ...options, [toggle.key]: v === true })}
                className="mt-0.5"
              />
              <div className="flex flex-col gap-0.5">
                <Label htmlFor={`${id}-${toggle.key}`}>{toggle.label}</Label>
                <p className="text-muted-foreground text-xs">{toggle.description}</p>
              </div>
            </div>
          ))}
        </fieldset>
      )}

      <Collapsible open={advancedOpen} onOpenChange={setAdvancedOpen}>
        <CollapsibleTrigger className="focus-visible:ring-ring/50 flex w-full items-center gap-1.5 rounded-md py-1 text-sm font-medium outline-none focus-visible:ring-[3px]">
          <ChevronRight
            className={cn("size-4 transition-transform", advancedOpen && "rotate-90")}
            aria-hidden="true"
          />
          Advanced settings
        </CollapsibleTrigger>
        <CollapsibleContent className="mt-2 flex flex-col gap-4 rounded-lg border p-3">
          <div className="grid gap-4 md:grid-cols-2">
            <div className="flex flex-col gap-1.5">
              <Label htmlFor={`${id}-reparse`}>Reparse points and links</Label>
              <NativeSelect
                id={`${id}-reparse`}
                value={options.reparsePolicy}
                onChange={(e) =>
                  onChange({ ...options, reparsePolicy: e.target.value as ReparsePolicy })
                }
                aria-describedby={`${id}-reparse-help`}
              >
                {REPARSE_POLICIES.map((policy) => (
                  <option key={policy} value={policy}>
                    {REPARSE_POLICY_LABELS[policy].label}
                  </option>
                ))}
              </NativeSelect>
              <p id={`${id}-reparse-help`} className="text-muted-foreground text-xs">
                {REPARSE_POLICY_LABELS[options.reparsePolicy].description}
              </p>
            </div>

            <fieldset className="flex flex-col gap-1.5">
              <legend className="mb-1.5 text-sm font-medium">Performance preset</legend>
              <RadioGroup
                value={options.performancePreset}
                onValueChange={(v) =>
                  onChange({ ...options, performancePreset: v as PerformancePreset })
                }
                className="flex flex-wrap gap-3"
                aria-label="Performance preset"
              >
                {PERFORMANCE_PRESETS.map((preset) => (
                  <div key={preset} className="flex items-center gap-1.5">
                    <RadioGroupItem id={`${id}-perf-${preset}`} value={preset} />
                    <Label htmlFor={`${id}-perf-${preset}`} className="font-normal">
                      {PERFORMANCE_PRESET_LABELS[preset].label}
                    </Label>
                  </div>
                ))}
              </RadioGroup>
              <p className="text-muted-foreground text-xs">
                {PERFORMANCE_PRESET_LABELS[options.performancePreset].description}
              </p>
            </fieldset>
          </div>

          <div className="flex flex-col gap-1.5">
            <Label htmlFor={`${id}-exclusions`}>Exclusions</Label>
            <Textarea
              id={`${id}-exclusions`}
              value={exclusionsText}
              onChange={(e) => onExclusionsTextChange(e.target.value)}
              placeholder={"One path prefix or pattern per line, e.g.\nC:\\Windows\\WinSxS\n*.tmp"}
              rows={3}
              spellCheck={false}
              aria-invalid={exclusionErrors.length > 0 || undefined}
              aria-describedby={`${id}-exclusions-help`}
            />
            <div id={`${id}-exclusions-help`} className="text-xs" aria-live="polite">
              {exclusionErrors.length > 0 ? (
                <ul className="text-destructive list-disc pl-4">
                  {exclusionErrors.map((err) => (
                    <li key={err}>{err}</li>
                  ))}
                </ul>
              ) : (
                <span className="text-muted-foreground">
                  Excluded folders are skipped and recorded as skipped, not as errors.
                </span>
              )}
            </div>
          </div>
        </CollapsibleContent>
      </Collapsible>

      <div className="flex items-start gap-2.5">
        <Checkbox
          id={`${id}-remember`}
          checked={remember}
          onCheckedChange={(v) => onRememberChange(v === true)}
          className="mt-0.5"
        />
        <div className="flex flex-col gap-0.5">
          <Label htmlFor={`${id}-remember`}>
            Remember {targetCount === 1 ? "this location" : "these locations"}
          </Label>
          <p className="text-muted-foreground text-xs">
            Saves the friendly name and this profile as defaults. Network credentials are never
            stored.
          </p>
        </div>
      </div>
    </div>
  );
}
