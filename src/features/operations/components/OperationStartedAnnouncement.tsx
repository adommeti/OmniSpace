import { X } from "lucide-react";
import { useState } from "react";

import { Button } from "@/components/ui/button";
import { formatCount } from "@/lib/formatting/number";
import { OPERATION_LABELS } from "@/lib/tauri";

import { useLastStartedOperation, useOperation } from "../hooks";

/**
 * Names the operation a confirmed batch just started and says where to watch
 * it. Before this existed, confirming a batch from the scan workspace
 * (`SelectionOperations` in `FilesView`) gave no feedback at all: its
 * `onStarted` just cleared the selection, and progress was visible only to
 * a user who happened to navigate to the Operations page — a dead end for
 * keyboard and screen-reader users (UX_SPEC §16).
 *
 * Mounted once at the app root (`AppProviders`), not inside the selection
 * toolbar that started the operation: that toolbar unmounts as soon as the
 * last plan is accepted (`onStarted` clears the selection in that render —
 * for a multi-share quarantine, after the final share),
 * so anything nested inside it would be created and destroyed in a single
 * commit and never reach the accessibility tree. Reading `useOperation` here
 * — off the Operations route — is also what proves the progress figure keeps
 * moving: it only updates because `useOperationEvents` is mounted globally
 * now, not just on `OperationsPage`.
 */
export function OperationStartedAnnouncement() {
  const started = useLastStartedOperation();
  const [dismissedId, setDismissedId] = useState<string | null>(null);
  const record = useOperation(started?.operationId ?? null).data;

  if (!started || started.operationId === dismissedId) return null;

  const label = OPERATION_LABELS[started.kind];
  const progress =
    record && record.totalItems > 0
      ? ` — ${formatCount(record.processedItems)} of ${formatCount(record.totalItems)} done`
      : "";

  return (
    <div
      role="status"
      className="bg-secondary text-secondary-foreground fixed inset-x-0 bottom-4 z-50 mx-auto flex w-fit max-w-md items-center gap-2 rounded-md border px-3 py-1.5 text-xs shadow-md"
    >
      <span>
        {label} started{progress}. Track it on the Operations page.
      </span>
      <Button
        variant="ghost"
        size="sm"
        className="h-6 shrink-0 px-1.5"
        onClick={() => setDismissedId(started.operationId)}
      >
        <X aria-hidden="true" className="size-3" />
        <span className="sr-only">Dismiss</span>
      </Button>
    </div>
  );
}
