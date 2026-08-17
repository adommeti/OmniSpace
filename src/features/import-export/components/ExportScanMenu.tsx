import { Archive, Download, FileSpreadsheet, FileText, Loader2, X } from "lucide-react";
import { useState } from "react";

import type { WorkspaceView } from "@/app/routes";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import type { WorkspaceState } from "@/features/explorer";
import { ProgressRow } from "@/components/progress-row";
import { formatBytes } from "@/lib/formatting/bytes";
import { AppErrorException, type ExportOutcome, type JobKind, type ScanSummary } from "@/lib/tauri";

import {
  useCancelImportExport,
  useExportCsv,
  useExportScan,
  useExportXlsx,
  useImportExportProgress,
} from "../hooks";
import { buildReportScope } from "../scope";

type ExportKind = "package" | "csv" | "xlsx";

const JOB_KIND_OF: Record<ExportKind, JobKind> = {
  package: "exportPackage",
  csv: "exportReport",
  xlsx: "exportReport",
};

const OPTIONS: {
  kind: ExportKind;
  icon: typeof Archive;
  title: string;
  description: string;
}[] = [
  {
    kind: "package",
    icon: Archive,
    title: "Full scan snapshot (.omniscan)",
    description: "Everything this scan recorded — reimport it elsewhere as an offline snapshot.",
  },
  {
    kind: "csv",
    icon: FileText,
    title: "Current view (CSV)",
    description: "The rows, filters and scope you're looking at right now, as plain text.",
  },
  {
    kind: "xlsx",
    icon: FileSpreadsheet,
    title: "Analysis workbook (XLSX)",
    description: "The current view as a typed spreadsheet, with an export-info sheet.",
  },
];

interface ExportScanMenuProps {
  scan: ScanSummary;
  view: WorkspaceView;
  state: WorkspaceState;
}

/**
 * Export control (UX_SPEC §13): the three documented options, built from
 * shadcn/ui primitives since there is no dropdown-menu component in this
 * project. CSV/XLSX reuse the live workspace filter/scope/sort/size mode via
 * `buildReportScope`, so the export is exactly the view on screen.
 */
export function ExportScanMenu({ scan, view, state }: ExportScanMenuProps) {
  const [open, setOpen] = useState(false);
  // Mirrors WorkspaceProvider's own quantisation; a fresh instant here is fine
  // since it is only used to freeze age-relative filters for this one export.
  const [nowMs] = useState(() => Math.floor(Date.now() / 60_000) * 60_000);
  const [runningKind, setRunningKind] = useState<ExportKind | null>(null);
  const [outcome, setOutcome] = useState<ExportOutcome | null>(null);

  const exportPackage = useExportScan();
  const exportCsv = useExportCsv();
  const exportXlsx = useExportXlsx();
  const cancel = useCancelImportExport();

  const activeJobKind = runningKind ? JOB_KIND_OF[runningKind] : null;
  const progress = useImportExportProgress(activeJobKind ?? "exportPackage", runningKind !== null);

  const pending = runningKind !== null;
  const failure = exportPackage.error ?? exportCsv.error ?? exportXlsx.error;
  const errorMessage = failure instanceof AppErrorException ? failure.error.message : null;

  const reset = () => {
    exportPackage.reset();
    exportCsv.reset();
    exportXlsx.reset();
    setOutcome(null);
    setRunningKind(null);
  };

  const close = (next: boolean) => {
    if (!next) reset();
    setOpen(next);
  };

  const settle = (result: ExportOutcome | null) => {
    setRunningKind(null);
    // result === null means the save dialog was dismissed: deliberate no-op.
    if (result) setOutcome(result);
  };

  const run = (kind: ExportKind) => {
    setOutcome(null);
    setRunningKind(kind);
    if (kind === "package") {
      exportPackage.mutate(
        { scanId: scan.scanId, includeSummary: true },
        { onSuccess: settle, onError: () => setRunningKind(null) },
      );
      return;
    }
    const scope = buildReportScope({ scan, view, state, nowMs });
    const mutation = kind === "csv" ? exportCsv : exportXlsx;
    mutation.mutate({ scope }, { onSuccess: settle, onError: () => setRunningKind(null) });
  };

  return (
    <>
      <Button variant="outline" size="sm" onClick={() => setOpen(true)}>
        <Download aria-hidden="true" /> Export
      </Button>
      <Dialog open={open} onOpenChange={close}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Export</DialogTitle>
            <DialogDescription>
              Scan snapshots and reports carry metadata, paths, filenames, owners and hashes — never
              file contents.
            </DialogDescription>
          </DialogHeader>

          {outcome ? (
            <div className="flex flex-col gap-2 rounded-md border p-3 text-sm">
              <p className="font-medium">Export complete</p>
              <p className="text-muted-foreground truncate font-mono text-xs" title={outcome.path}>
                {outcome.path}
              </p>
              <p className="text-muted-foreground text-xs">{formatBytes(outcome.bytes)}</p>
            </div>
          ) : (
            <div className="flex flex-col gap-1.5" role="group" aria-label="Export options">
              {OPTIONS.map(({ kind, icon: Icon, title, description }) => (
                <button
                  key={kind}
                  type="button"
                  disabled={pending}
                  onClick={() => run(kind)}
                  className="hover:bg-accent flex items-start gap-3 rounded-md border px-3 py-2 text-left text-sm transition-colors disabled:pointer-events-none disabled:opacity-50"
                >
                  {runningKind === kind ? (
                    <Loader2 aria-hidden="true" className="mt-0.5 size-4 shrink-0 animate-spin" />
                  ) : (
                    <Icon aria-hidden="true" className="mt-0.5 size-4 shrink-0" />
                  )}
                  <span className="flex flex-col">
                    <span className="font-medium">{title}</span>
                    <span className="text-muted-foreground text-xs">{description}</span>
                  </span>
                </button>
              ))}
            </div>
          )}

          {pending && (
            <div className="flex items-center gap-2">
              <ProgressRow
                className="flex-1"
                label="Export progress"
                value={null}
                caption={progress ? PHASE_CAPTION[progress.phase] : "Preparing…"}
              />
              {progress && (
                <Button
                  variant="outline"
                  size="sm"
                  className="h-7"
                  disabled={cancel.isPending}
                  onClick={() => cancel.mutate(progress.jobId)}
                >
                  <X aria-hidden="true" /> Stop
                </Button>
              )}
            </div>
          )}

          {errorMessage && (
            <p role="alert" className="text-destructive text-xs">
              {errorMessage}
            </p>
          )}

          <DialogFooter>
            <Button variant="outline" onClick={() => close(false)} disabled={pending}>
              {outcome ? "Close" : "Cancel"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  );
}

const PHASE_CAPTION: Record<string, string> = {
  preparing: "Preparing…",
  writing: "Writing…",
  validating: "Validating…",
  installing: "Installing…",
  finalizing: "Finishing…",
  done: "Done",
  failed: "Failed",
  cancelled: "Cancelled",
};
