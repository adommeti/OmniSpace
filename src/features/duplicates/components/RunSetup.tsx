import { Play } from "lucide-react";
import { useMemo, useState } from "react";

import { EmptyState } from "@/components/states";
import { ScanSourceBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Label } from "@/components/ui/label";
import { NativeSelect } from "@/components/ui/native-select";
import { Switch } from "@/components/ui/switch";
import { formatBytes } from "@/lib/formatting/bytes";
import type { DuplicatePerformancePreset, DuplicateRunConfig, ScanSummary } from "@/lib/tauri";
import { DEFAULT_DUPLICATE_CONFIG, isActiveScan } from "@/lib/tauri";

/** Offered minimum sizes. Small files dominate counts and free almost nothing. */
const MIN_SIZES = [
  { bytes: 1, label: "No minimum" },
  { bytes: 64 * 1024, label: "64 KB" },
  { bytes: 1024 * 1024, label: "1 MB" },
  { bytes: 16 * 1024 * 1024, label: "16 MB" },
  { bytes: 128 * 1024 * 1024, label: "128 MB" },
] as const;

const PRESETS: { value: DuplicatePerformancePreset; label: string; hint: string }[] = [
  { value: "low", label: "Low", hint: "One reader. Kindest to a busy machine or share." },
  { value: "balanced", label: "Balanced", hint: "Half the configured readers." },
  { value: "maximum", label: "Maximum", hint: "Every configured reader." },
];

interface RunSetupProps {
  scans: readonly ScanSummary[];
  busy: boolean;
  disabledReason?: string;
  onStart: (config: DuplicateRunConfig) => void;
}

/**
 * Scope and staging choices for a new analysis (UX_SPEC §10). Duplicate
 * detection reads file contents, so it never starts without this form.
 */
export function RunSetup({ scans, busy, disabledReason, onStart }: RunSetupProps) {
  const eligible = useMemo(() => scans.filter((s) => !isActiveScan(s)), [scans]);
  const [selected, setSelected] = useState<string[]>([]);
  const [minSizeBytes, setMinSizeBytes] = useState<number>(DEFAULT_DUPLICATE_CONFIG.minSizeBytes);
  const [fingerprint, setFingerprint] = useState(DEFAULT_DUPLICATE_CONFIG.fingerprint);
  const [verifyBytes, setVerifyBytes] = useState(DEFAULT_DUPLICATE_CONFIG.verifyBytes);
  const [performancePreset, setPerformancePreset] = useState<DuplicatePerformancePreset>(
    DEFAULT_DUPLICATE_CONFIG.performancePreset,
  );

  if (eligible.length === 0) {
    return (
      <EmptyState
        title="No finished scans to analyse"
        description="Duplicate detection reads the files a completed scan indexed. Run a scan first, or wait for the one in progress to finish."
      />
    );
  }

  const toggle = (scanId: string) =>
    setSelected((prev) =>
      prev.includes(scanId) ? prev.filter((id) => id !== scanId) : [...prev, scanId],
    );

  const start = () =>
    onStart({
      scopes: selected.map((scanId) => ({ scanId, nodeId: null })),
      minSizeBytes,
      fingerprint,
      verifyBytes,
      performancePreset,
    });

  return (
    <section
      aria-labelledby="dup-setup"
      className="bg-card flex flex-col gap-4 rounded-lg border p-4"
    >
      <div>
        <h3 id="dup-setup" className="text-sm font-semibold">
          New analysis
        </h3>
        <p className="text-muted-foreground text-sm">
          Files are read on this machine only, and only once you start. Contents never leave the
          computer.
        </p>
      </div>

      <fieldset className="flex flex-col gap-2">
        <legend className="text-xs font-medium">Scopes</legend>
        <p className="text-muted-foreground text-xs">
          Select one or more scans. A group may span every scope you pick. Imported snapshots can be
          analysed; acting on their files needs a rescan first.
        </p>
        <ul className="grid gap-1 sm:grid-cols-2">
          {eligible.map((scan) => (
            <li key={scan.scanId}>
              <label className="hover:bg-accent flex items-center gap-2 rounded-md px-2 py-1.5 text-sm">
                <Checkbox
                  checked={selected.includes(scan.scanId)}
                  onCheckedChange={() => toggle(scan.scanId)}
                  aria-label={`Include ${scan.displayName}${scan.source === "imported" ? ", imported snapshot" : ""}`}
                />
                <span className="min-w-0 flex-1 truncate">{scan.displayName}</span>
                <ScanSourceBadge source={scan.source} />
                <span className="text-muted-foreground shrink-0 text-xs tabular-nums">
                  {formatBytes(scan.logicalBytes)}
                </span>
              </label>
            </li>
          ))}
        </ul>
      </fieldset>

      <div className="grid gap-4 sm:grid-cols-2">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="dup-min-size">Smallest file to consider</Label>
          <NativeSelect
            id="dup-min-size"
            value={minSizeBytes}
            onChange={(e) => setMinSizeBytes(Number(e.target.value))}
          >
            {MIN_SIZES.map((option) => (
              <option key={option.bytes} value={option.bytes}>
                {option.label}
              </option>
            ))}
          </NativeSelect>
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="dup-preset">Hashing performance</Label>
          <NativeSelect
            id="dup-preset"
            value={performancePreset}
            onChange={(e) => setPerformancePreset(e.target.value as DuplicatePerformancePreset)}
          >
            {PRESETS.map((preset) => (
              <option key={preset.value} value={preset.value}>
                {preset.label}
              </option>
            ))}
          </NativeSelect>
          <p className="text-muted-foreground text-xs">
            {PRESETS.find((p) => p.value === performancePreset)?.hint}
          </p>
        </div>
      </div>

      <div className="flex flex-col gap-3">
        <label className="flex items-start gap-3 text-sm">
          <Switch
            checked={fingerprint}
            onCheckedChange={setFingerprint}
            aria-label="Sample before hashing"
          />
          <span>
            Sample before hashing
            <span className="text-muted-foreground block text-xs">
              Reads a block from each end first. Files that already differ there are never read in
              full.
            </span>
          </span>
        </label>
        <label className="flex items-start gap-3 text-sm">
          <Switch
            checked={verifyBytes}
            onCheckedChange={setVerifyBytes}
            aria-label="Compare bytes after hashing"
          />
          <span>
            Compare bytes after hashing
            <span className="text-muted-foreground block text-xs">
              High assurance: re-reads every confirmed member and compares byte for byte. Roughly
              doubles the reading.
            </span>
          </span>
        </label>
      </div>

      <div className="flex flex-wrap items-center gap-3">
        <Button onClick={start} disabled={busy || selected.length === 0 || Boolean(disabledReason)}>
          <Play aria-hidden="true" /> Start analysis
        </Button>
        <span className="text-muted-foreground text-xs" role="status">
          {disabledReason ??
            (selected.length === 0
              ? "Select at least one scope."
              : `${selected.length} scope${selected.length === 1 ? "" : "s"} selected.`)}
        </span>
      </div>
    </section>
  );
}
