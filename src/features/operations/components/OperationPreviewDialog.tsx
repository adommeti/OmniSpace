import { AlertTriangle, ArrowRight, ShieldAlert } from "lucide-react";
import { useState } from "react";

import { ConfirmDialog, type ConfirmSeverity } from "@/components/confirm-dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import type { OperationPreview } from "@/lib/tauri";
import { OPERATION_LABELS, OPERATION_TONE } from "@/lib/tauri";

/** Batches above this size ask for the operation name to be typed out. */
const TYPED_CONFIRMATION_ITEMS = 25;

const RECOVERABILITY_TEXT = {
  nothingRemoved: "Nothing is removed. The originals stay where they are.",
  osRecycleBin: "Windows keeps a copy in the Recycle Bin, which you can restore yourself.",
  movedElsewhere: "The items still exist, at the destination below.",
  notRecoverable: "This cannot be undone by OmniSpace or by Windows.",
} as const;

/**
 * What revalidation can prove on the backend's platform (issue #10). The
 * weaker case is stated, not hidden: the user is about to authorise a change
 * and is entitled to know what "we checked" means here.
 */
const REVALIDATION_TEXT = {
  fileIdentity: "Each file is re-checked by file identity, size and time right before it changes.",
  sizeAndTime:
    "Each file is re-checked by size and modification time only right before it changes; a byte-identical replacement would not be detected.",
} as const;

const TONE_TO_SEVERITY: Record<string, ConfirmSeverity> = {
  neutral: "neutral",
  caution: "neutral",
  warning: "warning",
  destructive: "destructive",
};

interface OperationPreviewDialogProps {
  preview: OperationPreview | null;
  open: boolean;
  pending?: boolean;
  /** A confirmation the backend refused (e.g. another operation is still running). */
  error?: string | null;
  onOpenChange: (open: boolean) => void;
  onConfirm: (operationId: string) => void;
}

/**
 * The confirmation step (UX_SPEC §12). It states what will happen, to how many
 * items, where they go, what will be skipped, and how recoverable the result
 * is — before anything is touched.
 *
 * The danger hierarchy is carried by `OPERATION_TONE`, so Recycle and
 * Quarantine can never be styled like a permanent delete.
 */
export function OperationPreviewDialog({
  preview,
  open,
  pending = false,
  error = null,
  onOpenChange,
  onConfirm,
}: OperationPreviewDialogProps) {
  const [typed, setTyped] = useState("");

  if (!preview) return null;

  const label = OPERATION_LABELS[preview.kind.kind];
  const tone = OPERATION_TONE[preview.kind.kind];
  const severity = TONE_TO_SEVERITY[tone] ?? "neutral";
  const permanent = preview.kind.kind === "permanentDelete";
  const needsTyped = permanent && preview.itemCount >= TYPED_CONFIRMATION_ITEMS;
  const willAct = preview.itemCount - preview.missing - preview.unsupported;

  return (
    <ConfirmDialog
      open={open}
      onOpenChange={(next) => {
        if (!next) setTyped("");
        onOpenChange(next);
      }}
      title={`${label} ${formatCount(preview.itemCount)} item${preview.itemCount === 1 ? "" : "s"}?`}
      description={RECOVERABILITY_TEXT[preview.recoverability]}
      severity={severity}
      confirmLabel={label}
      pending={pending}
      confirmDisabled={willAct <= 0 || (needsTyped && typed.trim().toLowerCase() !== "delete")}
      onConfirm={() => {
        setTyped("");
        onConfirm(preview.operationId);
      }}
    >
      <div className="flex flex-col gap-3 text-sm">
        {error && (
          <p role="alert" className="text-destructive text-xs">
            {error}
          </p>
        )}

        <dl className="grid grid-cols-2 gap-x-4 gap-y-1.5">
          <dt className="text-muted-foreground">Source</dt>
          <dd className="truncate font-medium" title={preview.sourceSummary}>
            {preview.sourceSummary}
          </dd>
          <dt className="text-muted-foreground">Total size</dt>
          <dd className="font-medium tabular-nums">{formatBytes(preview.totalBytes)}</dd>
          {preview.directoryCount > 0 && (
            <>
              <dt className="text-muted-foreground">Folders</dt>
              <dd className="font-medium tabular-nums">{formatCount(preview.directoryCount)}</dd>
            </>
          )}
          {preview.destination && (
            <>
              <dt className="text-muted-foreground">Destination</dt>
              <dd className="truncate font-medium" title={preview.destination}>
                {preview.destination}
              </dd>
            </>
          )}
          {preview.collisions > 0 && (
            <>
              <dt className="text-muted-foreground">Name already taken</dt>
              <dd className="font-medium tabular-nums">{formatCount(preview.collisions)}</dd>
            </>
          )}
          {preview.missing > 0 && (
            <>
              <dt className="text-muted-foreground">Already gone</dt>
              <dd className="font-medium tabular-nums">{formatCount(preview.missing)}</dd>
            </>
          )}
        </dl>

        <p className="text-muted-foreground text-xs">{REVALIDATION_TEXT[preview.revalidation]}</p>

        {preview.warnings.length > 0 && (
          <ul className="flex flex-col gap-1.5" aria-label="Warnings">
            {preview.warnings.map((warning) => (
              <li key={warning} className="text-muted-foreground flex items-start gap-2">
                <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
                <span>{warning}</span>
              </li>
            ))}
          </ul>
        )}

        {preview.items.length > 0 && (
          <div className="max-h-40 overflow-y-auto rounded-md border">
            <ul className="divide-y text-xs" aria-label="Items">
              {preview.items.slice(0, 20).map((item) => (
                <li
                  key={`${item.scanId}:${item.nodeId}`}
                  className="flex items-center gap-2 px-2 py-1"
                >
                  <span className="min-w-0 flex-1 truncate" title={item.displayPath}>
                    {item.displayPath}
                  </span>
                  {item.destinationPath && (
                    <>
                      <ArrowRight className="text-muted-foreground size-3" aria-hidden="true" />
                      <span
                        className="text-muted-foreground min-w-0 flex-1 truncate"
                        title={item.destinationPath}
                      >
                        {item.destinationPath}
                      </span>
                    </>
                  )}
                  {item.issue && (
                    <span className="text-muted-foreground shrink-0 uppercase">{item.issue}</span>
                  )}
                </li>
              ))}
            </ul>
            {preview.itemCount > preview.items.length && (
              <p className="text-muted-foreground px-2 py-1 text-xs">
                and {formatCount(preview.itemCount - preview.items.length)} more
              </p>
            )}
          </div>
        )}

        {needsTyped && (
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="operation-typed-confirmation" className="flex items-center gap-2">
              <ShieldAlert className="size-4" aria-hidden="true" />
              Type <span className="font-mono font-semibold">delete</span> to confirm
            </Label>
            <Input
              id="operation-typed-confirmation"
              value={typed}
              autoComplete="off"
              onChange={(e) => setTyped(e.target.value)}
            />
          </div>
        )}
      </div>
    </ConfirmDialog>
  );
}
