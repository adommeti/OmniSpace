import { Archive, Copy, FolderInput, PencilLine, ShieldAlert, Trash2, Undo2 } from "lucide-react";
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
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { AppErrorException } from "@/lib/tauri";
import type {
  OperationItemRef,
  OperationKind,
  OperationKindId,
  OperationPreview,
} from "@/lib/tauri";
import { DEFAULT_COLLISION_POLICY, OPERATION_LABELS } from "@/lib/tauri";

import {
  useDiscardOperationPreview,
  useExecuteOperation,
  useOperationCapabilities,
  usePreviewOperation,
} from "../hooks";
import { OperationPreviewDialog } from "./OperationPreviewDialog";

/** Actions that need a destination path before they can be previewed. */
const NEEDS_DESTINATION: Partial<Record<OperationKindId, { title: string; hint: string }>> = {
  copy: { title: "Copy to", hint: "Full path of the destination folder" },
  move: { title: "Move to", hint: "Full path of the destination folder" },
  archiveZip: { title: "Archive to", hint: "Full path of the ZIP file to create" },
  quarantine: {
    title: "Quarantine folder",
    hint: "Preferably a folder on the same share as the items",
  },
  rename: { title: "New name", hint: "A name only — no folders, no path separators" },
};

interface SelectionOperationsProps {
  items: readonly OperationItemRef[];
  /** Where the selection came from; recorded in the journal (PRD FR-906). */
  initiatedBy: string;
  /** A path from the selection, used to suggest a quarantine root. */
  contextPath?: string;
  onCompleted?: (operationId: string) => void;
  /**
   * When set, every action is disabled and this explanation is shown instead
   * (e.g. an imported scan: its paths have not been revalidated against this
   * machine's filesystem — see ADR-012 "Known gaps"). No reconciliation flow
   * is invented here; the selection is simply blocked.
   */
  disabledReason?: string;
}

/**
 * The actions offered for a selection (UX_SPEC §12). Nothing here mutates
 * anything: each button previews a plan, and the preview dialog is what the
 * user confirms.
 *
 * Recycle is offered only where a Recycle Bin exists, and permanent delete is
 * always a separate button — never a fallback for a refused recycle.
 */
export function SelectionOperations({
  items,
  initiatedBy,
  contextPath,
  onCompleted,
  disabledReason,
}: SelectionOperationsProps) {
  const capabilities = useOperationCapabilities(contextPath ?? null);
  const preview = usePreviewOperation();
  const execute = useExecuteOperation();
  const discard = useDiscardOperationPreview();
  const [prompt, setPrompt] = useState<{ kind: OperationKindId; value: string } | null>(null);
  const [pending, setPending] = useState<OperationPreview | null>(null);
  const [error, setError] = useState<string | null>(null);

  const blocked = disabledReason !== undefined;
  const single = items.length === 1;
  const disabled = blocked || items.length === 0 || preview.isPending || execute.isPending;

  if (blocked) {
    return (
      <p role="status" className="text-muted-foreground text-xs">
        File operations are disabled for this scan: {disabledReason}
      </p>
    );
  }

  const start = (kind: OperationKind) => {
    setError(null);
    preview.mutate(
      {
        kind,
        items: [...items],
        collisionPolicy: DEFAULT_COLLISION_POLICY,
        initiatedBy,
      },
      {
        onSuccess: (result) => setPending(result),
        onError: (e) =>
          setError(
            e instanceof AppErrorException ? e.error.message : "The plan could not be previewed.",
          ),
      },
    );
  };

  const openPrompt = (kind: OperationKindId) =>
    setPrompt({
      kind,
      value: kind === "quarantine" ? (capabilities.data?.suggestedQuarantineRoot ?? "") : "",
    });

  const submitPrompt = () => {
    if (!prompt) return;
    const value = prompt.value.trim();
    if (value === "") return;
    setPrompt(null);
    switch (prompt.kind) {
      case "copy":
        return start({ kind: "copy", destination: value });
      case "move":
        return start({ kind: "move", destination: value });
      case "archiveZip":
        return start({ kind: "archiveZip", destination: value });
      case "quarantine":
        return start({ kind: "quarantine", quarantineRoot: value });
      case "rename":
        return start({ kind: "rename", newName: value });
      default:
        return undefined;
    }
  };

  const promptCopy = prompt ? NEEDS_DESTINATION[prompt.kind] : undefined;

  return (
    <>
      <div
        className="flex flex-wrap items-center gap-1.5"
        role="group"
        aria-label="File operations"
      >
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={disabled}
          onClick={() => openPrompt("copy")}
        >
          <Copy aria-hidden="true" /> {OPERATION_LABELS.copy}
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={disabled}
          onClick={() => openPrompt("move")}
        >
          <FolderInput aria-hidden="true" /> {OPERATION_LABELS.move}
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={disabled || !single}
          title={single ? undefined : "Rename applies to a single item"}
          onClick={() => openPrompt("rename")}
        >
          <PencilLine aria-hidden="true" /> {OPERATION_LABELS.rename}
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={disabled}
          onClick={() => openPrompt("archiveZip")}
        >
          <Archive aria-hidden="true" /> {OPERATION_LABELS.archiveZip}
        </Button>
        {capabilities.data?.recycleBin && (
          <Button
            variant="outline"
            size="sm"
            className="border-warning/40 text-warning-foreground dark:text-warning h-7"
            disabled={disabled}
            onClick={() => start({ kind: "recycle" })}
          >
            <Undo2 aria-hidden="true" /> {OPERATION_LABELS.recycle}
          </Button>
        )}
        <Button
          variant="outline"
          size="sm"
          className="border-warning/40 text-warning-foreground dark:text-warning h-7"
          disabled={disabled}
          onClick={() => openPrompt("quarantine")}
        >
          <ShieldAlert aria-hidden="true" /> {OPERATION_LABELS.quarantine}
        </Button>
        <Button
          variant="destructive"
          size="sm"
          className="h-7"
          disabled={disabled}
          onClick={() => start({ kind: "permanentDelete" })}
        >
          <Trash2 aria-hidden="true" /> {OPERATION_LABELS.permanentDelete}
        </Button>
      </div>

      {error && (
        <p role="alert" className="text-destructive text-xs">
          {error}
        </p>
      )}

      <Dialog open={prompt !== null} onOpenChange={(open) => !open && setPrompt(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{promptCopy?.title ?? "Destination"}</DialogTitle>
            <DialogDescription>{promptCopy?.hint}</DialogDescription>
          </DialogHeader>
          <div className="flex flex-col gap-1.5">
            <Label htmlFor="operation-destination">
              {prompt?.kind === "rename" ? "New name" : "Path"}
            </Label>
            <Input
              id="operation-destination"
              value={prompt?.value ?? ""}
              autoComplete="off"
              onChange={(e) => setPrompt((p) => (p ? { ...p, value: e.target.value } : p))}
              onKeyDown={(e) => {
                if (e.key === "Enter") submitPrompt();
              }}
            />
          </div>
          <DialogFooter>
            <Button variant="outline" onClick={() => setPrompt(null)}>
              Cancel
            </Button>
            <Button disabled={(prompt?.value ?? "").trim() === ""} onClick={submitPrompt}>
              {prompt ? OPERATION_LABELS[prompt.kind] : "Continue"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <OperationPreviewDialog
        preview={pending}
        open={pending !== null}
        pending={execute.isPending}
        onOpenChange={(open) => {
          // Radix only calls this for a user dismissal -- Escape, the close
          // button, a click outside. Confirming and failing both clear
          // `pending` through the mutation callbacks below, which closes the
          // dialog by prop and does not come through here, so the preview
          // `execute` has already consumed is never discarded twice.
          if (open) return;
          if (pending) discard.mutate(pending.operationId);
          setPending(null);
        }}
        onConfirm={(operationId) => {
          execute.mutate(operationId, {
            onSuccess: (record) => {
              setPending(null);
              onCompleted?.(record.operationId);
            },
            onError: (e) => {
              setPending(null);
              setError(
                e instanceof AppErrorException ? e.error.message : "The operation could not start.",
              );
            },
          });
        }}
      />
    </>
  );
}
