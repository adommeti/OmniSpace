import { HardDrive, Loader2, Network, Plus, X } from "lucide-react";
import { useId, useState, type FormEvent } from "react";

import { ErrorState } from "@/components/states";
import { StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { ACCESS_BADGE } from "@/lib/scan-state";
import type { VolumeInfo } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { parseWindowsPath } from "@/lib/validation/paths";

import { useValidateLocation, useVolumes } from "../../hooks";
import { VolumeCard } from "./VolumeCard";
import { type SelectedTarget, sameTarget, validationToTarget, volumeToTarget } from "./selection";

interface ChooseLocationsStepProps {
  selected: SelectedTarget[];
  onChange: (next: SelectedTarget[]) => void;
}

function SectionTitle({ id, children }: { id: string; children: React.ReactNode }) {
  return (
    <h3 id={id} className="text-muted-foreground text-xs font-semibold tracking-wide uppercase">
      {children}
    </h3>
  );
}

function VolumeSection({
  title,
  volumes,
  emptyText,
  selected,
  onToggle,
}: {
  title: string;
  volumes: VolumeInfo[];
  emptyText: string;
  selected: SelectedTarget[];
  onToggle: (volume: VolumeInfo, checked: boolean) => void;
}) {
  const id = useId();
  return (
    <section aria-labelledby={id} className="flex flex-col gap-2">
      <SectionTitle id={id}>{title}</SectionTitle>
      {volumes.length === 0 ? (
        <p className="text-muted-foreground text-sm">{emptyText}</p>
      ) : (
        <div className="grid grid-cols-2 gap-2 md:grid-cols-3">
          {volumes.map((volume) => (
            <VolumeCard
              key={volume.rootPath}
              volume={volume}
              checked={selected.some((t) => sameTarget(t, volume.rootPath))}
              onCheckedChange={(checked) => onToggle(volume, checked)}
            />
          ))}
        </div>
      )}
    </section>
  );
}

export function ChooseLocationsStep({ selected, onChange }: ChooseLocationsStepProps) {
  const volumes = useVolumes();
  const validate = useValidateLocation();
  const [uncInput, setUncInput] = useState("");
  const [touched, setTouched] = useState(false);
  const uncId = useId();
  const uncHelpId = `${uncId}-help`;

  const syntax = parseWindowsPath(uncInput);
  const syntaxMessage = touched && uncInput.trim().length > 0 && !syntax.ok ? syntax.message : null;
  const probeError = validate.isError ? toAppError(validate.error) : null;
  const probeRejected =
    validate.data && validate.data.access === "unavailable" ? validate.data.error : undefined;
  const invalid = syntaxMessage !== null || probeRejected !== undefined || probeError !== null;

  const toggleVolume = (volume: VolumeInfo, checked: boolean) => {
    if (checked) {
      if (selected.some((t) => sameTarget(t, volume.rootPath))) return;
      onChange([...selected, volumeToTarget(volume)]);
    } else {
      onChange(selected.filter((t) => !sameTarget(t, volume.rootPath)));
    }
  };

  const addUnc = (event: FormEvent) => {
    event.preventDefault();
    setTouched(true);
    if (!syntax.ok) return;
    validate.mutate(uncInput, {
      onSuccess: (result) => {
        if (result.access === "unavailable") return; // explained inline; nothing added
        if (!selected.some((t) => sameTarget(t, result.displayPath))) {
          onChange([...selected, validationToTarget(result)]);
        }
        setUncInput("");
        setTouched(false);
      },
    });
  };

  const rename = (path: string, displayName: string) =>
    onChange(selected.map((t) => (sameTarget(t, path) ? { ...t, displayName } : t)));
  const remove = (path: string) => onChange(selected.filter((t) => !sameTarget(t, path)));

  const byKind = (kinds: VolumeInfo["kind"][]) =>
    (volumes.data ?? []).filter((v) => kinds.includes(v.kind));

  return (
    <div className="flex flex-col gap-5">
      {volumes.isPending && (
        <div
          className="grid grid-cols-2 gap-2 md:grid-cols-3"
          role="status"
          aria-busy="true"
          aria-label="Loading drives"
        >
          {Array.from({ length: 6 }, (_, i) => (
            <Skeleton key={i} className="h-16" />
          ))}
        </div>
      )}
      {volumes.isError && (
        <ErrorState
          compact
          error={toAppError(volumes.error)}
          onRetry={() => void volumes.refetch()}
        />
      )}
      {volumes.isSuccess && (
        <>
          <VolumeSection
            title="Local volumes"
            volumes={byKind(["fixed", "optical", "unknown"])}
            emptyText="No local volumes detected."
            selected={selected}
            onToggle={toggleVolume}
          />
          <VolumeSection
            title="Removable drives"
            volumes={byKind(["removable"])}
            emptyText="No removable drives detected."
            selected={selected}
            onToggle={toggleVolume}
          />
          <VolumeSection
            title="Mapped drives"
            volumes={byKind(["mapped"])}
            emptyText="No mapped drives for the current Windows identity."
            selected={selected}
            onToggle={toggleVolume}
          />
        </>
      )}

      <form onSubmit={addUnc} className="flex flex-col gap-2" aria-labelledby={`${uncId}-title`}>
        <SectionTitle id={`${uncId}-title`}>UNC path or folder</SectionTitle>
        <div className="flex items-start gap-2">
          <div className="flex-1">
            <Label htmlFor={uncId} className="sr-only">
              UNC path or folder
            </Label>
            <Input
              id={uncId}
              value={uncInput}
              onChange={(e) => {
                setUncInput(e.target.value);
                if (validate.data || validate.error) validate.reset();
              }}
              onBlur={() => setTouched(true)}
              placeholder="\\server\share or D:\Folder"
              spellCheck={false}
              autoComplete="off"
              aria-invalid={invalid || undefined}
              aria-describedby={uncHelpId}
              className="font-mono"
            />
          </div>
          <Button
            type="submit"
            variant="outline"
            disabled={validate.isPending || uncInput.trim() === ""}
          >
            {validate.isPending ? (
              <Loader2 className="animate-spin" aria-hidden="true" />
            ) : (
              <Plus aria-hidden="true" />
            )}
            {validate.isPending ? "Checking…" : "Check and add"}
          </Button>
        </div>
        <p id={uncHelpId} className="text-xs" aria-live="polite">
          {syntaxMessage ? (
            <span className="text-destructive">{syntaxMessage}</span>
          ) : probeError ? (
            <span className="text-destructive">{probeError.message}</span>
          ) : probeRejected ? (
            <span className="text-destructive">
              {probeRejected.message}
              {probeRejected.details ? ` ${probeRejected.details}` : ""}
            </span>
          ) : (
            <span className="text-muted-foreground">
              Checked with your current Windows identity. OmniSpace never asks for or stores share
              passwords.
            </span>
          )}
        </p>
      </form>

      <section aria-labelledby={`${uncId}-selected`} className="flex flex-col gap-2">
        <SectionTitle id={`${uncId}-selected`}>
          Selected locations
          <span className="ml-1.5 font-normal normal-case tabular-nums">{selected.length}</span>
        </SectionTitle>
        {selected.length === 0 ? (
          <p className="text-muted-foreground rounded-md border border-dashed p-3 text-sm">
            Pick one or more drives above or add a UNC path.
          </p>
        ) : (
          <ul className="divide-y rounded-lg border">
            {selected.map((target) => {
              const isNetwork =
                target.targetKind === "uncPath" || target.targetKind === "mappedDrive";
              const Icon = isNetwork ? Network : HardDrive;
              const badge = ACCESS_BADGE[target.access];
              return (
                <li key={target.displayPath} className="flex flex-col gap-1.5 px-3 py-2">
                  <div className="flex items-center gap-2">
                    <Icon className="text-muted-foreground size-4 shrink-0" aria-hidden="true" />
                    <span
                      className="min-w-0 flex-1 truncate font-mono text-xs"
                      title={target.displayPath}
                    >
                      {target.displayPath}
                    </span>
                    <StatusBadge tone={badge.tone}>{badge.label}</StatusBadge>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon"
                      className="size-7"
                      onClick={() => remove(target.displayPath)}
                      aria-label={`Remove ${target.displayPath}`}
                    >
                      <X aria-hidden="true" />
                    </Button>
                  </div>
                  <div className="flex flex-wrap items-center gap-2 pl-6">
                    <Label
                      htmlFor={`name-${target.displayPath}`}
                      className="text-muted-foreground text-xs"
                    >
                      Friendly name
                    </Label>
                    <Input
                      id={`name-${target.displayPath}`}
                      value={target.displayName}
                      onChange={(e) => rename(target.displayPath, e.target.value)}
                      className="h-7 max-w-xs text-xs"
                      aria-label={`Friendly name for ${target.displayPath}`}
                    />
                    <span className="text-muted-foreground text-[11px]">
                      {target.filesystem ?? ""}
                      {target.capacityBytes !== null &&
                        ` · ${formatBytes(target.freeBytes, 0)} free of ${formatBytes(target.capacityBytes, 0)}`}
                    </span>
                  </div>
                  {(target.accessMessage || target.warnings.length > 0) && (
                    <p className="text-warning-foreground dark:text-warning pl-6 text-xs">
                      {[target.accessMessage, ...target.warnings].filter(Boolean).join(" ")}
                    </p>
                  )}
                </li>
              );
            })}
          </ul>
        )}
      </section>
    </div>
  );
}
