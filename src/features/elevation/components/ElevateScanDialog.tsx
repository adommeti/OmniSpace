import { ConfirmDialog } from "@/components/confirm-dialog";
import type { ElevationCapabilities } from "@/lib/tauri";
import { UNSIGNED_PUBLISHER_WARNING } from "@/lib/tauri";

interface ElevateScanDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** The one folder this elevation authorises. Rendered as data, not markup. */
  root: string;
  /** How many unreadable paths this scan recorded under that folder. */
  deniedCount: number;
  capabilities: ElevationCapabilities;
  pending?: boolean;
  onConfirm: () => void;
}

/**
 * The step between "Rescan elevated…" and the Windows prompt. It exists to make
 * consent informed rather than reflexive, so it states three things the prompt
 * itself will not: which folder is being authorised, that the authority ends
 * with this one task, and — while the build is unsigned — that Windows will
 * attribute the request to an unknown publisher (ADR-015 decision 5).
 */
export function ElevateScanDialog({
  open,
  onOpenChange,
  root,
  deniedCount,
  capabilities,
  pending = false,
  onConfirm,
}: ElevateScanDialogProps) {
  return (
    <ConfirmDialog
      open={open}
      onOpenChange={onOpenChange}
      severity="warning"
      title="Read this folder as administrator?"
      description="Windows will show a User Account Control prompt. Nothing is read with administrator rights unless you approve it there."
      confirmLabel="Show the Windows prompt"
      cancelLabel="Not now"
      pending={pending}
      onConfirm={onConfirm}
    >
      <div className="flex flex-col gap-3 text-sm">
        <div>
          <p className="text-muted-foreground text-xs">This authorises one folder:</p>
          <p className="mt-0.5 font-mono text-[11px] break-all">{root}</p>
        </div>
        <p className="text-muted-foreground text-xs">
          {deniedCount === 1
            ? "1 recorded path under it could not be read by the current account."
            : `${deniedCount} recorded paths under it could not be read by the current account.`}{" "}
          The elevated task reads that folder and then exits. It cannot delete, move or rename
          anything, and a different folder needs its own prompt.
        </p>
        {!capabilities.signed && (
          <p
            role="note"
            className="border-warning/40 bg-warning/10 text-warning-foreground dark:text-warning rounded-md border px-2 py-1.5 text-xs"
          >
            {UNSIGNED_PUBLISHER_WARNING}
          </p>
        )}
      </div>
    </ConfirmDialog>
  );
}
