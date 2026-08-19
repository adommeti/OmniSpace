import { Download, EyeOff, FolderOpen, Loader2 } from "lucide-react";
import { useId, useState } from "react";

import { StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { useBackend } from "@/lib/backend";
import { formatBytes } from "@/lib/formatting/bytes";
import { AppErrorException, type ExportOutcome } from "@/lib/tauri";

import { collectClientInfo } from "../client-info";
import { useExportDiagnostics } from "../hooks";

type PathMode = "redacted" | "withPaths";

const MODES: {
  value: PathMode;
  icon: typeof EyeOff;
  title: string;
  description: string;
}[] = [
  {
    value: "redacted",
    icon: EyeOff,
    title: "Without paths (recommended)",
    description:
      "Every folder path, filename and scan name is replaced by a short code. The same folder gets the same code throughout the file, so errors still group together, but the codes mean nothing outside this one export and cannot be turned back into paths.",
  },
  {
    value: "withPaths",
    icon: FolderOpen,
    title: "With paths",
    description:
      "Paths are written exactly as they are on this machine, unaltered. Choose this only when whoever reads the file is meant to see where things live.",
  },
];

/**
 * The diagnostics export (PRD FR-1400, SECURITY_AND_PRIVACY.md §128).
 *
 * The choice is presented before the file is written, not buried in a setting,
 * and "without paths" is the default — an export nobody thought about is a
 * redacted one. The tone follows `ExportScanMenu`: say plainly what the file
 * carries and what it never carries.
 */
export function DiagnosticExportCard() {
  const backend = useBackend();
  const [mode, setMode] = useState<PathMode>("redacted");
  const [outcome, setOutcome] = useState<ExportOutcome | null>(null);
  const [dismissed, setDismissed] = useState(false);
  const exportBundle = useExportDiagnostics();
  const groupLabelId = useId();

  const includePaths = mode === "withPaths";
  const failure =
    exportBundle.error instanceof AppErrorException ? exportBundle.error.error.message : null;

  const run = () => {
    setOutcome(null);
    setDismissed(false);
    exportBundle.mutate(
      { includePaths, client: collectClientInfo(backend.kind) },
      {
        onSuccess: (result) => {
          // `null` means the save dialog was dismissed: a decision, not a
          // failure, so it gets a neutral note rather than an error.
          if (result) setOutcome(result);
          else setDismissed(true);
        },
      },
    );
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>Export diagnostics</CardTitle>
        <CardDescription>
          One JSON file describing this build, this machine and what the scan engine has been doing.
          It carries counters, worker budgets and the errors scans recorded — never file contents,
          and never your API key.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4 text-sm">
        <fieldset className="flex flex-col gap-2">
          <legend id={groupLabelId} className="mb-2 font-medium">
            Paths in the exported file
          </legend>
          <RadioGroup
            aria-labelledby={groupLabelId}
            value={mode}
            onValueChange={(next) => setMode(next as PathMode)}
            className="gap-2"
          >
            {MODES.map(({ value, icon: Icon, title, description }) => (
              <Label
                key={value}
                htmlFor={`export-mode-${value}`}
                className="hover:bg-accent/50 has-[:checked]:border-primary flex items-start gap-3 rounded-md border p-3 font-normal"
              >
                <RadioGroupItem id={`export-mode-${value}`} value={value} className="mt-1" />
                <span className="flex flex-col gap-1">
                  <span className="flex items-center gap-2 font-medium">
                    <Icon aria-hidden="true" className="size-4 shrink-0" />
                    {title}
                  </span>
                  <span className="text-muted-foreground text-xs">{description}</span>
                </span>
              </Label>
            ))}
          </RadioGroup>
        </fieldset>

        <p
          role="status"
          aria-live="polite"
          className="text-muted-foreground flex flex-wrap items-center gap-2 text-xs"
        >
          This export will be written
          {includePaths ? (
            <StatusBadge tone="warning">with real paths</StatusBadge>
          ) : (
            <StatusBadge tone="success">without paths</StatusBadge>
          )}
        </p>

        <div className="flex items-center gap-3">
          <Button onClick={run} disabled={exportBundle.isPending}>
            {exportBundle.isPending ? (
              <Loader2 aria-hidden="true" className="animate-spin" />
            ) : (
              <Download aria-hidden="true" />
            )}
            Export diagnostics
          </Button>
          <span className="text-muted-foreground text-xs">You choose where the file is saved.</span>
        </div>

        <div aria-live="polite" className="flex flex-col gap-1 empty:hidden">
          {outcome && (
            <div className="flex flex-col gap-1 rounded-md border p-3">
              <p className="font-medium">Export complete</p>
              <p className="text-muted-foreground font-mono text-xs break-all" title={outcome.path}>
                {outcome.path}
              </p>
              <p className="text-muted-foreground text-xs">
                {formatBytes(outcome.bytes)} ·{" "}
                {includePaths ? "paths included" : "paths replaced by codes"}
              </p>
            </div>
          )}
          {dismissed && <p className="text-muted-foreground text-xs">Export cancelled.</p>}
        </div>

        {failure && (
          <p role="alert" className="text-destructive text-xs">
            {failure}
          </p>
        )}
      </CardContent>
    </Card>
  );
}
