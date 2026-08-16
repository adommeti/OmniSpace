import { Filter, Search, X } from "lucide-react";
import { useState, type ComponentProps } from "react";

import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { NativeSelect } from "@/components/ui/native-select";
import { formatBytes } from "@/lib/formatting/bytes";
import type { ObjectType } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { ALL_OBJECT_TYPES, countActiveFilters, type FilesFilter } from "../workspace-state";

const SIZE_PRESETS: { label: string; value: number | undefined }[] = [
  { label: "Any size", value: undefined },
  { label: "≥ 1 MiB", value: 1_048_576 },
  { label: "≥ 100 MiB", value: 104_857_600 },
  { label: "≥ 1 GiB", value: 1_073_741_824 },
  { label: "≥ 10 GiB", value: 10_737_418_240 },
];

const AGE_PRESETS: { label: string; value: number | undefined }[] = [
  { label: "Any age", value: undefined },
  { label: "Older than 30 days", value: 30 },
  { label: "Older than 90 days", value: 90 },
  { label: "Older than 1 year", value: 365 },
  { label: "Older than 2 years", value: 730 },
  { label: "Older than 5 years", value: 1_825 },
];

const TYPE_PRESETS: { label: string; value: ObjectType[] | undefined }[] = [
  { label: "Files only", value: undefined },
  { label: "Files and folders", value: [...ALL_OBJECT_TYPES] },
  { label: "Folders only", value: ["directory"] },
  { label: "Reparse points", value: ["reparsePoint"] },
];

interface FilesFilterBarProps {
  filter: FilesFilter;
  onChange: (next: FilesFilter) => void;
  className?: string;
}

/**
 * Filter controls for the grid. Every control maps to a `NodeFilter` field
 * that SQLite evaluates; nothing is filtered in the browser.
 */
export function FilesFilterBar({ filter, onChange, className }: FilesFilterBarProps) {
  const extText = filter.extensions?.map((e) => e || "(none)").join(", ") ?? "";

  const patch = (p: Partial<FilesFilter>) => {
    const next: FilesFilter = { ...filter, ...p };
    for (const key of Object.keys(next) as (keyof FilesFilter)[]) {
      const v = next[key];
      if (v === undefined || v === "" || (Array.isArray(v) && v.length === 0)) delete next[key];
    }
    onChange(next);
  };

  const commitName = (name: string) => {
    const q = name.trim();
    if ((filter.nameContains ?? "") !== q) patch({ nameContains: q || undefined });
  };
  const commitExt = (ext: string) => {
    const list = ext
      .split(/[,\s]+/)
      .map((e) => e.trim().replace(/^\./, "").toLowerCase())
      .filter((e) => e.length > 0)
      .map((e) => (e === "(none)" || e === "none" || e === "-" ? "" : e))
      .slice(0, 50);
    patch({ extensions: list.length ? [...new Set(list)] : undefined });
  };

  const active = countActiveFilters(filter);
  const sizeIndex = SIZE_PRESETS.findIndex((p) => p.value === filter.minLogicalSize);
  const ageIndex = AGE_PRESETS.findIndex((p) => p.value === filter.olderThanDays);
  const typeIndex = TYPE_PRESETS.findIndex(
    (p) => JSON.stringify(p.value) === JSON.stringify(filter.objectTypes),
  );

  return (
    <div className={cn("flex flex-col gap-2", className)}>
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-[12rem] flex-1 md:max-w-xs">
          <Search
            aria-hidden="true"
            className="text-muted-foreground pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2"
          />
          <CommitInput
            key={filter.nameContains ?? ""}
            initialValue={filter.nameContains ?? ""}
            onCommit={commitName}
            aria-label="Name contains"
            placeholder="Name contains…"
            className="h-8 pl-7 text-xs"
          />
        </div>
        <CommitInput
          key={extText}
          initialValue={extText}
          onCommit={commitExt}
          aria-label="Extensions (comma separated)"
          placeholder="Extensions: jpg, mp4, (none)"
          className="h-8 w-[13rem] text-xs"
        />
        <NativeSelect
          aria-label="Minimum size"
          className="h-8 w-[9rem] text-xs"
          value={sizeIndex === -1 ? "custom" : String(sizeIndex)}
          onChange={(e) => patch({ minLogicalSize: SIZE_PRESETS[Number(e.target.value)]?.value })}
        >
          {SIZE_PRESETS.map((p, i) => (
            <option key={p.label} value={i}>
              {p.label}
            </option>
          ))}
          {sizeIndex === -1 && filter.minLogicalSize !== undefined && (
            <option value="custom">≥ {formatBytes(filter.minLogicalSize)}</option>
          )}
        </NativeSelect>
        <NativeSelect
          aria-label="Modified age"
          className="h-8 w-[11.5rem] text-xs"
          value={ageIndex === -1 ? "custom" : String(ageIndex)}
          onChange={(e) => patch({ olderThanDays: AGE_PRESETS[Number(e.target.value)]?.value })}
        >
          {AGE_PRESETS.map((p, i) => (
            <option key={p.label} value={i}>
              {p.label}
            </option>
          ))}
          {ageIndex === -1 && filter.olderThanDays !== undefined && (
            <option value="custom">Older than {filter.olderThanDays} days</option>
          )}
        </NativeSelect>
        <NativeSelect
          aria-label="Object type"
          className="h-8 w-[10.5rem] text-xs"
          value={typeIndex === -1 ? 0 : typeIndex}
          onChange={(e) => patch({ objectTypes: TYPE_PRESETS[Number(e.target.value)]?.value })}
        >
          {TYPE_PRESETS.map((p, i) => (
            <option key={p.label} value={i}>
              {p.label}
            </option>
          ))}
        </NativeSelect>
        <label className="flex h-8 items-center gap-1.5 text-xs">
          <Checkbox
            checked={filter.hasErrors === true}
            onCheckedChange={(v) => patch({ hasErrors: v === true ? true : undefined })}
            aria-label="Only items with scan errors"
          />
          With errors
        </label>
        {active > 0 && (
          <Button variant="ghost" size="sm" className="h-8" onClick={() => onChange({})}>
            <X aria-hidden="true" /> Clear {active} filter{active === 1 ? "" : "s"}
          </Button>
        )}
      </div>
      {(filter.ownerSids?.length ||
        filter.newerThanDays !== undefined ||
        filter.maxLogicalSize !== undefined) && (
        <div className="text-muted-foreground flex flex-wrap items-center gap-1.5 text-[11px]">
          <Filter aria-hidden="true" className="size-3" />
          {filter.ownerSids?.map((sid) => (
            <Chip
              key={sid}
              label={`Owner ${sid}`}
              onRemove={() => patch({ ownerSids: filter.ownerSids?.filter((s) => s !== sid) })}
            />
          ))}
          {filter.newerThanDays !== undefined && (
            <Chip
              label={`Modified within ${filter.newerThanDays} days`}
              onRemove={() => patch({ newerThanDays: undefined })}
            />
          )}
          {filter.maxLogicalSize !== undefined && (
            <Chip
              label={`≤ ${formatBytes(filter.maxLogicalSize)}`}
              onRemove={() => patch({ maxLogicalSize: undefined })}
            />
          )}
        </div>
      )}
    </div>
  );
}

/** Text input that reports its value on Enter/blur; remount (key) to reset. */
function CommitInput({
  initialValue,
  onCommit,
  ...props
}: { initialValue: string; onCommit: (value: string) => void } & Omit<
  ComponentProps<typeof Input>,
  "value" | "onChange" | "onBlur" | "onKeyDown"
>) {
  const [value, setValue] = useState(initialValue);
  return (
    <Input
      {...props}
      value={value}
      onChange={(e) => setValue(e.target.value)}
      onBlur={() => onCommit(value)}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          onCommit(value);
        }
      }}
    />
  );
}

function Chip({ label, onRemove }: { label: string; onRemove: () => void }) {
  return (
    <span className="bg-secondary text-secondary-foreground inline-flex h-6 max-w-[20rem] items-center gap-1 rounded-md pr-1 pl-2">
      <span className="truncate">{label}</span>
      <button
        type="button"
        aria-label={`Remove filter ${label}`}
        onClick={onRemove}
        className="hover:bg-accent rounded p-0.5"
      >
        <X aria-hidden="true" className="size-3" />
      </button>
    </span>
  );
}
