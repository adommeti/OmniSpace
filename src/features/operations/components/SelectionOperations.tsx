import {
  Archive,
  Copy,
  FolderInput,
  PencilLine,
  ShieldAlert,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";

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
import { useAppSettings } from "@/features/settings/hooks";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import { AppErrorException, isActiveOperation } from "@/lib/tauri";
import type {
  OperationItemRef,
  OperationKind,
  OperationKindId,
  OperationPlan,
  OperationPlanGroup,
  OperationPreview,
  QuarantineRootEntry,
} from "@/lib/tauri";
import { DEFAULT_COLLISION_POLICY, OPERATION_LABELS } from "@/lib/tauri";

import { archiveFileName, pickerKindFor, pickerStartIn } from "../destination";
import {
  useDiscardOperationPreview,
  useExecuteOperation,
  useOperation,
  useOperationCapabilities,
  usePreviewOperation,
  useResolveQuarantineRoots,
} from "../hooks";
import { DestinationPickerButton } from "./DestinationPickerButton";
import { OperationPreviewDialog } from "./OperationPreviewDialog";

/** Actions that need a destination path before they can be previewed. */
const NEEDS_DESTINATION: Partial<Record<OperationKindId, { title: string; hint: string }>> = {
  copy: { title: "Copy to", hint: "Full path of the destination folder" },
  move: { title: "Move to", hint: "Full path of the destination folder" },
  archiveZip: { title: "Archive to", hint: "Full path of the ZIP file to create" },
  quarantine: {
    title: "Quarantine folder",
    hint: "Quarantined files stay on the share they are on; confirm one folder per share",
  },
  rename: { title: "New name", hint: "A name only — no folders, no path separators" },
};

/**
 * Why an imported scan's selection cannot be operated on (ADR-012 "Known
 * gaps"). Shared by the explorer and the duplicates view so the two never
 * drift. Finding duplicates only reads, so that stays available (#13).
 */
export const IMPORTED_SCAN_DISABLED_REASON =
  "it's an offline snapshot — its paths must be revalidated against this machine's live filesystem before anything can be moved, copied or deleted. Rescan this location to do that. You can still find duplicates in it.";

/**
 * Announces the bar's appearance -- nothing else does: it renders only while
 * something is selected, so mounting it is the only cue a screen-reader user
 * gets. The region starts empty because assistive technology does not
 * reliably read content a live region was created with, so the message is
 * filled in a moment later, once mounted.
 */
function SelectionAnnouncer({ blocked }: { blocked: boolean }) {
  const [message, setMessage] = useState("");
  useEffect(() => {
    // eslint-disable-next-line react-hooks/set-state-in-effect -- the region must start empty (see the doc comment above) and this is what fills it, once, right after mount -- not a value derivable from render.
    setMessage(
      blocked
        ? "Selection actions unavailable for this selection."
        : "Selection actions available.",
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps -- deliberately the mount-time value of `blocked` only: the announcement fires once, right after mount (see the doc comment above), and must not re-fire (or change) if the selection is blocked or unblocked later while the bar stays mounted.
  }, []);
  return (
    <div role="status" aria-live="polite" className="sr-only">
      {message}
    </div>
  );
}

/**
 * One quarantine prompt row, plus what the field opened with so the picker
 * can start there again once the user clears what they typed.
 */
type QuarantineRow = QuarantineRootEntry & { readonly prefilled: string };

/**
 * One prompt at a time. Single-value kinds hold `value`; quarantine holds one
 * editable root per share (spec §2), each with the items on that share.
 * `prefilled` is what the field (or row) opened with -- not necessarily what
 * it holds now -- so the picker still has somewhere sensible to start after
 * the user clears it.
 */
type Prompt =
  | { kind: "copy" | "move" | "archiveZip" | "rename"; value: string; prefilled: string }
  | { kind: "quarantine"; rows: QuarantineRow[] };

interface SelectionOperationsProps {
  items: readonly OperationItemRef[];
  /** Where the selection came from; recorded in the journal (PRD FR-906). */
  initiatedBy: string;
  /**
   * First selected path; only used to name a single-item archive (see
   * `archiveFileName`). Recycle availability is platform-wide
   * (`useOperationCapabilities`) and, for network shares, checked per item
   * at preview time.
   */
  contextPath?: string;
  /**
   * Called once every operation for this selection has started (for a
   * multi-share quarantine, after the last share's preview is confirmed);
   * callers release the selection here.
   */
  onStarted?: (operationId: string) => void;
  /**
   * When set, every action is disabled and this explanation is shown instead
   * (e.g. an imported scan: its paths have not been revalidated against this
   * machine's filesystem — see ADR-012 "Known gaps"). No reconciliation flow
   * is invented here; the selection is simply blocked.
   */
  disabledReason?: string;
  /** Duplicate groups the items came from (duplicates view only). */
  groups?: readonly OperationPlanGroup[];
  /** Logical bytes of the selection, for the summary line. */
  selectedBytes?: number;
  /**
   * Qualifier shown after the size (e.g. "logical" where logical vs on-disk
   * matters). Ignored when there is no `selectedBytes`.
   */
  sizeLabel?: string;
  /** Duplicate groups the selection spans, for the summary line. */
  groupCount?: number;
  /** Renders a Clear button when provided. */
  onClear?: () => void;
  /**
   * Selected rows the caller knows about when not all are on screen (e.g. a
   * selection that spans a page the explorer isn't currently showing);
   * defaults to `items.length`. Used for the "N selected" summary and
   * whether the bar renders at all, so the bar (and Clear) stay reachable
   * even while `items` itself is empty because nothing selected is on the
   * current page.
   */
  selectedCount?: number;
}

function shareLabel(entry: QuarantineRootEntry): string {
  return entry.share ?? "Local drive";
}

/**
 * The bottom action bar for a selection (UX_SPEC §12): "N selected across M
 * groups · size · Clear", then the actions. Rendered only while something is
 * selected, as a landmark region so it can be reached directly, and announced
 * once on appearance. The explorer and the duplicates view share it.
 *
 * Nothing here mutates anything: each button previews a plan, and the preview
 * dialog is what the user confirms. Recycle is offered only where a Recycle
 * Bin exists (a platform check); network-share items are marked unsupported
 * by the preview instead, and permanent delete is always a separate button —
 * never a fallback for a refused recycle.
 *
 * A quarantine that spans shares becomes one plan per share, previewed and
 * confirmed in turn (`queue`); `OperationKind::Quarantine` keeps its single
 * root, and each plan is its own journal entry.
 */
export function SelectionOperations({
  items,
  initiatedBy,
  contextPath,
  onStarted,
  disabledReason,
  groups,
  selectedBytes,
  sizeLabel,
  groupCount,
  onClear,
  selectedCount,
}: SelectionOperationsProps) {
  const capabilities = useOperationCapabilities();
  const settings = useAppSettings();
  const preview = usePreviewOperation();
  const execute = useExecuteOperation();
  const discard = useDiscardOperationPreview();
  const resolveRoots = useResolveQuarantineRoots();
  const [prompt, setPrompt] = useState<Prompt | null>(null);
  const [pending, setPending] = useState<OperationPreview | null>(null);
  /** Plans still to preview once the current preview is confirmed or dismissed. */
  const [queue, setQueue] = useState<OperationPlan[]>([]);
  /**
   * The just-started operation a queued batch is waiting on. Only one
   * operation runs at a time (mirrors `MAX_ACTIVE_OPERATIONS` in
   * `operations::service`), so the next share cannot even be confirmed
   * until this one reaches a terminal state -- set only when `queue` still
   * has plans left; a single plan never sets it.
   */
  const [awaiting, setAwaiting] = useState<string | null>(null);
  /** How many plans the current queued batch started with, for "k of N". */
  const [batchSize, setBatchSize] = useState(0);
  const [error, setError] = useState<string | null>(null);
  /** A failed native dialog, shown inside the prompt; separate from `error`, which is preview/execute failures. */
  const [pickError, setPickError] = useState<string | null>(null);
  /** The single-value field, so a pick can return focus to it (disabling the picker button while it runs blurs the button to `body`). */
  const destinationInputRef = useRef<HTMLInputElement>(null);

  const awaitedOperation = useOperation(awaiting);

  const blocked = disabledReason !== undefined;
  const single = items.length === 1;
  /**
   * A plan is in flight, or a multi-share quarantine still has shares left to
   * preview or start. Clearing the selection now would unmount this component
   * and orphan whatever is mid-request.
   */
  const busy =
    awaiting !== null ||
    queue.length > 0 ||
    preview.isPending ||
    execute.isPending ||
    resolveRoots.isPending;
  const disabled = blocked || items.length === 0 || busy;
  /** Rows the caller knows about even when none of them are on the current page. */
  const count = selectedCount ?? items.length;

  const defaults = settings.data?.operations;
  const collisionPolicy = defaults?.collisionPolicy ?? DEFAULT_COLLISION_POLICY;

  const plan = (kind: OperationKind, planItems: readonly OperationItemRef[]): OperationPlan => ({
    kind,
    items: [...planItems],
    collisionPolicy,
    initiatedBy,
    ...(groups && groups.length > 0 ? { groups: [...groups] } : {}),
  });

  const start = (first: OperationPlan, rest: OperationPlan[] = []) => {
    setError(null);
    setQueue(rest);
    preview.mutate(first, {
      onSuccess: (result) => setPending(result),
      onError: (e) => {
        setQueue([]);
        setAwaiting(null);
        setError(
          e instanceof AppErrorException ? e.error.message : "The plan could not be previewed.",
        );
      },
    });
  };

  /** After a preview closes, move on to the next queued plan, if any. */
  const advance = () => {
    const [next, ...rest] = queue;
    if (next) start(next, rest);
  };

  // Once the operation a queued batch is waiting on reaches a terminal
  // state, move on to the next share. `useOperationEvents` (mounted once at
  // the app root) writes every `operations://*` event straight into this
  // same `useOperation` cache entry, so this fires off the live progress
  // feed rather than the 15s poll backstop. TanStack Query v5 has no
  // `onSuccess` on `useQuery` any more, so an effect is the sanctioned way
  // to react to that cache entry settling -- not a derivable render value.
  useEffect(() => {
    if (!awaiting) return;
    const record = awaitedOperation.data;
    if (record && !isActiveOperation(record.state)) {
      // eslint-disable-next-line react-hooks/set-state-in-effect -- reacting to an external store (the query cache) settling, not deriving render state; `advance`/`queue` read fresh values, so depending on them would re-run this on every plan change instead of only when the awaited record turns terminal.
      setAwaiting(null);
      advance();
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps -- `advance` closes over `queue`, which is exactly what must stay fresh here; adding it would re-run this effect (and risk re-advancing) on every unrelated plan/queue change instead of only when the awaited record turns terminal.
  }, [awaiting, awaitedOperation.data]);

  if (count === 0) return null;

  const openPrompt = (kind: OperationKindId) => {
    // A stale error from a previous attempt (any kind) should not linger
    // once the user starts a fresh one.
    setError(null);
    setPickError(null);
    switch (kind) {
      case "copy":
      case "move": {
        const prefilled = defaults?.copyMoveDestination ?? "";
        return setPrompt({ kind, value: prefilled, prefilled });
      }
      case "archiveZip": {
        const prefilled = defaults?.archiveFolder ?? "";
        return setPrompt({ kind, value: prefilled, prefilled });
      }
      case "rename":
        return setPrompt({ kind, value: "", prefilled: "" });
      case "quarantine":
        return resolveRoots.mutate([...items], {
          onSuccess: (rows) =>
            setPrompt({
              kind: "quarantine",
              rows: rows.map((row) => ({ ...row, prefilled: row.root })),
            }),
          onError: (e) =>
            setError(
              e instanceof AppErrorException
                ? e.error.message
                : "The quarantine folders could not be resolved.",
            ),
        });
      default:
        return undefined;
    }
  };

  const promptReady = (p: Prompt | null): boolean => {
    if (!p) return false;
    if (p.kind === "quarantine") {
      return p.rows.length > 0 && p.rows.every((r) => r.root.trim() !== "");
    }
    return p.value.trim() !== "";
  };

  const submitPrompt = () => {
    if (!prompt || !promptReady(prompt)) return;
    setPrompt(null);
    if (prompt.kind === "quarantine") {
      const plans = prompt.rows.map((row) =>
        plan({ kind: "quarantine", quarantineRoot: row.root.trim() }, row.items),
      );
      const [first, ...rest] = plans;
      if (first) {
        setBatchSize(plans.length);
        start(first, rest);
      }
      return;
    }
    const value = prompt.value.trim();
    switch (prompt.kind) {
      case "copy":
        return start(plan({ kind: "copy", destination: value }, items));
      case "move":
        return start(plan({ kind: "move", destination: value }, items));
      case "archiveZip":
        return start(plan({ kind: "archiveZip", destination: value }, items));
      case "rename":
        return start(plan({ kind: "rename", newName: value }, items));
      default:
        return undefined;
    }
  };

  const promptCopy = prompt ? NEEDS_DESTINATION[prompt.kind] : undefined;
  const picker = prompt ? pickerKindFor(prompt.kind) : null;

  /** Cancel and a dismissal (Escape, outside click, the close button) both just close the prompt -- neither submits anything. */
  const closePrompt = () => {
    setPrompt(null);
    setPickError(null);
  };

  const scope =
    groupCount === undefined
      ? ""
      : ` across ${formatCount(groupCount)} group${groupCount === 1 ? "" : "s"}`;
  const summary = [
    `${formatCount(count)} selected${scope}`,
    ...(selectedBytes !== undefined
      ? [[formatBytes(selectedBytes), sizeLabel].filter(Boolean).join(" ")]
      : []),
  ].join(" · ");

  return (
    <div
      role="region"
      aria-label="Selection actions"
      // sticky bottom-0: inert in the explorer (a fixed-height, overflow-hidden
      // column), but what pins the bar to the viewport on the Duplicates
      // page's scrolling list.
      className="bg-secondary text-secondary-foreground sticky bottom-0 z-30 flex flex-wrap items-center gap-2 rounded-md border px-3 py-1.5 text-xs shadow-md"
    >
      <span className="font-medium">{summary}</span>
      {onClear && (
        <Button variant="ghost" size="sm" className="ml-auto h-7" disabled={busy} onClick={onClear}>
          <X aria-hidden="true" /> Clear
        </Button>
      )}
      <div className="basis-full" />
      <SelectionAnnouncer blocked={blocked} />
      {blocked ? (
        <p className="text-muted-foreground text-xs">
          File operations are disabled: {disabledReason}
        </p>
      ) : (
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
              onClick={() => start(plan({ kind: "recycle" }, items))}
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
            onClick={() => start(plan({ kind: "permanentDelete" }, items))}
          >
            <Trash2 aria-hidden="true" /> {OPERATION_LABELS.permanentDelete}
          </Button>
        </div>
      )}

      {error && pending === null && (
        <p role="alert" className="text-destructive basis-full text-xs">
          {error}
        </p>
      )}

      {awaiting && (
        <p role="status" className="text-muted-foreground basis-full text-xs">
          Quarantining share {batchSize - queue.length} of {batchSize} — the next preview opens when
          this one finishes.
        </p>
      )}

      <Dialog
        open={prompt !== null}
        onOpenChange={(open) => {
          if (!open) closePrompt();
        }}
      >
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{promptCopy?.title ?? "Destination"}</DialogTitle>
            <DialogDescription>{promptCopy?.hint}</DialogDescription>
          </DialogHeader>
          {prompt && prompt.kind !== "quarantine" && (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="operation-destination">
                {prompt.kind === "rename" ? "New name" : "Path"}
              </Label>
              <div className="flex items-center gap-2">
                <Input
                  id="operation-destination"
                  ref={destinationInputRef}
                  value={prompt.value}
                  autoComplete="off"
                  onChange={(e) => setPrompt({ ...prompt, value: e.target.value })}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") submitPrompt();
                  }}
                />
                {picker && (
                  <DestinationPickerButton
                    kind={picker}
                    startIn={pickerStartIn(
                      picker,
                      prompt.value,
                      prompt.prefilled,
                      archiveFileName(contextPath, items.length),
                    )}
                    onPickStart={() => setPickError(null)}
                    onPicked={(path) => {
                      setPrompt((p) => (p && p.kind !== "quarantine" ? { ...p, value: path } : p));
                      destinationInputRef.current?.focus();
                    }}
                    onError={(e) => setPickError(e.message)}
                  />
                )}
              </div>
            </div>
          )}
          {prompt && prompt.kind === "quarantine" && (
            <div className="flex flex-col gap-3">
              {prompt.rows.map((row, index) => (
                // Keyed on `index`, not `row.share ?? row.root`: rows are
                // fixed-length and never reorder while the prompt is open,
                // but `row.root` is exactly what this row's `onChange`
                // edits -- keying on it would remount the `<Input>` (and
                // drop focus and the keystroke) on every character typed.
                <div key={index} className="flex flex-col gap-1.5">
                  <div className="flex items-center gap-2">
                    <Label htmlFor={`quarantine-root-${index}`}>{shareLabel(row)}</Label>
                    {row.suggested && (
                      <span className="bg-muted text-muted-foreground rounded px-1.5 py-0.5 text-xs">
                        suggested — not configured
                      </span>
                    )}
                  </div>
                  <div className="flex items-center gap-2">
                    <Input
                      id={`quarantine-root-${index}`}
                      aria-label={`Quarantine folder for ${shareLabel(row)}`}
                      value={row.root}
                      autoComplete="off"
                      onChange={(e) =>
                        setPrompt({
                          ...prompt,
                          rows: prompt.rows.map((r, i) =>
                            i === index ? { ...r, root: e.target.value } : r,
                          ),
                        })
                      }
                      onKeyDown={(e) => {
                        if (e.key === "Enter") submitPrompt();
                      }}
                    />
                    <DestinationPickerButton
                      kind="folder"
                      label={`Edit quarantine folder for ${shareLabel(row)}`}
                      startIn={pickerStartIn("folder", row.root, row.prefilled)}
                      onPickStart={() => setPickError(null)}
                      onPicked={(path) => {
                        setPrompt((p) =>
                          p && p.kind === "quarantine"
                            ? {
                                ...p,
                                rows: p.rows.map((r, i) =>
                                  i === index ? { ...r, root: path } : r,
                                ),
                              }
                            : p,
                        );
                        document.getElementById(`quarantine-root-${index}`)?.focus();
                      }}
                      onError={(e) => setPickError(e.message)}
                    />
                  </div>
                </div>
              ))}
              {prompt.rows.length > 1 && (
                <p className="text-muted-foreground text-xs">
                  This will run as {prompt.rows.length} operations, one per share.
                </p>
              )}
            </div>
          )}
          {pickError && (
            <p role="alert" className="text-destructive text-xs">
              {pickError}
            </p>
          )}
          <DialogFooter>
            <Button variant="outline" onClick={closePrompt}>
              Cancel
            </Button>
            <Button disabled={!promptReady(prompt)} onClick={submitPrompt}>
              {prompt ? OPERATION_LABELS[prompt.kind] : "Continue"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <OperationPreviewDialog
        preview={pending}
        open={pending !== null}
        pending={execute.isPending}
        error={error}
        onOpenChange={(open) => {
          // Radix only calls this for a user dismissal -- Escape, the close
          // button, a click outside. Confirming and failing both clear
          // `pending` through the mutation callbacks below, which closes the
          // dialog by prop and does not come through here, so the preview
          // `execute` has already consumed is never discarded twice.
          if (open) return;
          if (pending) discard.mutate(pending.operationId);
          setPending(null);
          // Otherwise a dismissed "blocked" confirmation would strand its
          // alert under the toolbar with no dialog left to show it in.
          setError(null);
          // A queued preview is only ever shown once its predecessor has
          // already reached a terminal state (see the `awaiting` effect
          // above), so dismissing it can move on immediately -- there is
          // nothing left to wait for.
          advance();
        }}
        onConfirm={(operationId) => {
          execute.mutate(operationId, {
            onSuccess: (record) => {
              setError(null);
              setPending(null);
              if (queue.length > 0) {
                // More shares to go: wait for this one to finish (only one
                // operation can run at a time) before previewing the next --
                // the selection is still needed for those, so it is not
                // released yet.
                setAwaiting(record.operationId);
              } else {
                // Nothing left to queue: this was the only plan, or the last
                // share of a quarantine. Every operation for this selection
                // has now started, so it is safe to release it.
                onStarted?.(record.operationId);
              }
            },
            onError: (e) => {
              if (e instanceof AppErrorException && e.error.code === "OPERATION_ALREADY_RUNNING") {
                // Another operation is still running -- nothing was consumed
                // on the backend side for this attempt, so leave the preview
                // (and the rest of the queue) exactly as it was: the user
                // can just confirm again once it clears.
                setError(e.error.message);
                return;
              }
              setPending(null);
              setQueue([]);
              setAwaiting(null);
              setError(
                e instanceof AppErrorException ? e.error.message : "The operation could not start.",
              );
            },
          });
        }}
      />
    </div>
  );
}
