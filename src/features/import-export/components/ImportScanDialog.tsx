import { Download, FileArchive, Loader2 } from "lucide-react";
import { useCallback, useState } from "react";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatDateTime } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import { AppErrorException, type ImportOutcome } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { useFileDrop, useImportScan } from "../hooks";

interface ImportScanDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

// Same string as Rust's `resolve_import_source` (IMPORT_SOURCE_WRONG_EXTENSION).
const WRONG_EXTENSION_MESSAGE = "OmniSpace only imports .omniscan files";

function firstPackagePath(paths: string[]): string | null {
  return paths.find((p) => /\.omniscan$/i.test(p)) ?? null;
}

/**
 * Import a `.omniscan` package (UX_SPEC §13). Two frontend-initiated paths
 * both end up calling `importScan`, which the Rust side re-validates hard
 * either way (`resolve_import_source`) — dropped paths are untrusted
 * (CLAUDE.md invariant 10) and the client-side `.omniscan` filter below is a
 * UX convenience, not the security boundary:
 *  - "browse" opens the native picker (`importScan(null)`).
 *  - a native OS drag/drop over the window (`useFileDrop`, backed by
 *    Tauri's `tauri://drag-*` channel — `dragDropEnabled` defaults to true,
 *    so HTML5 drop events never reach the DOM on Windows and this channel is
 *    the only path) picks the first `.omniscan` path out of the dropped list
 *    and calls `importScan(path)`.
 *
 * A `null` result (dialog dismissed) is a no-op, not an error: the dialog
 * simply stays on the picker step. A rejection (hostile/corrupt/stale
 * package, or a drop with no `.omniscan` file) surfaces a typed message
 * plainly.
 */
export function ImportScanDialog({ open, onOpenChange }: ImportScanDialogProps) {
  const importScan = useImportScan();
  const [result, setResult] = useState<ImportOutcome | null>(null);
  const [dropError, setDropError] = useState<string | null>(null);

  const close = (next: boolean) => {
    if (!next) {
      importScan.reset();
      setResult(null);
      setDropError(null);
    }
    onOpenChange(next);
  };

  const onImported = (outcome: ImportOutcome | null) => {
    // outcome === null means the native dialog was dismissed: deliberate no-op.
    if (outcome) setResult(outcome);
  };

  const browse = () => {
    importScan.mutate(null, { onSuccess: onImported });
  };

  const onDrop = useCallback(
    (paths: string[]) => {
      const path = firstPackagePath(paths);
      if (!path) {
        setDropError(WRONG_EXTENSION_MESSAGE);
        return;
      }
      setDropError(null);
      importScan.mutate(path, { onSuccess: onImported });
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps -- mutate is stable; importScan itself is not.
    [importScan.mutate],
  );

  const dragActive = useFileDrop(open && result === null && !importScan.isPending, onDrop);

  const errorMessage =
    importScan.error instanceof AppErrorException ? importScan.error.error.message : dropError;

  return (
    <Dialog open={open} onOpenChange={close}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Import a scan</DialogTitle>
          <DialogDescription>
            Bring in a .omniscan package exported from OmniSpace elsewhere. It opens as an offline
            snapshot — file operations stay disabled until its paths are revalidated against this
            machine.
          </DialogDescription>
        </DialogHeader>

        {result ? (
          <div className="flex flex-col gap-2 rounded-md border p-3 text-sm">
            <div className="flex items-center gap-2 font-medium">
              <FileArchive aria-hidden="true" className="size-4 shrink-0" />
              <span className="truncate">{result.displayName}</span>
            </div>
            <dl className="text-muted-foreground grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
              <dt>Source root</dt>
              <dd className="truncate font-mono">{result.rootDisplayPath}</dd>
              <dt>Exported</dt>
              <dd>{formatDateTime(result.exportedAt)}</dd>
              <dt>Contents</dt>
              <dd>
                {formatCount(result.fileCount)} files · {formatBytes(result.logicalBytes)}
              </dd>
              {result.partial && (
                <>
                  <dt>State</dt>
                  <dd className="text-warning-foreground dark:text-warning">
                    Partial — the source scan had not finished when it was exported
                  </dd>
                </>
              )}
            </dl>
          </div>
        ) : (
          <button
            type="button"
            onClick={browse}
            disabled={importScan.isPending}
            aria-label="Choose a .omniscan file to import"
            className={cn(
              "border-input hover:bg-accent flex flex-col items-center gap-2 rounded-lg border-2 border-dashed px-6 py-8 text-center text-sm transition-colors disabled:pointer-events-none disabled:opacity-50",
              dragActive && "border-primary bg-accent",
            )}
          >
            {importScan.isPending ? (
              <Loader2 aria-hidden="true" className="text-muted-foreground size-6 animate-spin" />
            ) : (
              <Download aria-hidden="true" className="text-muted-foreground size-6" />
            )}
            <span className="font-medium">
              {importScan.isPending
                ? "Validating package…"
                : "Drop a .omniscan file here, or click to choose one"}
            </span>
            <span className="text-muted-foreground text-xs">
              Dropped files are validated before anything is imported.
            </span>
          </button>
        )}

        {errorMessage && (
          <p role="alert" className="text-destructive text-xs">
            {errorMessage}
          </p>
        )}

        <DialogFooter>
          {result ? (
            <Button onClick={() => close(false)}>Done</Button>
          ) : (
            <Button variant="outline" onClick={() => close(false)} disabled={importScan.isPending}>
              Cancel
            </Button>
          )}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
