import { Download, FileArchive, Loader2 } from "lucide-react";
import { useState } from "react";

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

import { useImportScan } from "../hooks";

interface ImportScanDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

/**
 * Import a `.omniscan` package (UX_SPEC §13). The only frontend-initiated
 * path is "browse", which opens the native picker on the Rust side
 * (`import_scan(null)`); there is no drag-and-drop event plumbing anywhere
 * else in this codebase, and enabling native OS drag-and-drop needs a
 * Rust-side webview builder change owned by the Rust phase, so the drop zone
 * below is a clearly-labelled affordance that works by click rather than a
 * silently-broken drag target (see ADR-012 decision 7).
 *
 * A `null` result (dialog dismissed) is a no-op, not an error: the dialog
 * simply stays on the picker step. A rejection (hostile/corrupt/stale
 * package) surfaces the backend's typed `category: "import"` message plainly.
 */
export function ImportScanDialog({ open, onOpenChange }: ImportScanDialogProps) {
  const importScan = useImportScan();
  const [result, setResult] = useState<ImportOutcome | null>(null);

  const close = (next: boolean) => {
    if (!next) {
      importScan.reset();
      setResult(null);
    }
    onOpenChange(next);
  };

  const browse = () => {
    importScan.mutate(null, {
      onSuccess: (outcome) => {
        // outcome === null means the native dialog was dismissed: deliberate no-op.
        if (outcome) setResult(outcome);
      },
    });
  };

  const errorMessage =
    importScan.error instanceof AppErrorException ? importScan.error.error.message : null;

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
            onDragOver={(e) => e.preventDefault()}
            onDrop={(e) => e.preventDefault()}
            className="border-input hover:bg-accent flex flex-col items-center gap-2 rounded-lg border-2 border-dashed px-6 py-8 text-center text-sm transition-colors disabled:pointer-events-none disabled:opacity-50"
          >
            {importScan.isPending ? (
              <Loader2 aria-hidden="true" className="text-muted-foreground size-6 animate-spin" />
            ) : (
              <Download aria-hidden="true" className="text-muted-foreground size-6" />
            )}
            <span className="font-medium">
              {importScan.isPending ? "Validating package…" : "Click to choose a .omniscan file"}
            </span>
            <span className="text-muted-foreground text-xs">
              Drag-and-drop support isn't wired up in this build yet — use the picker.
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
