import { FolderOpen } from "lucide-react";

import { Button } from "@/components/ui/button";
import type { AppError, DestinationPickKind } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import { PICKER_BUTTON_NAMES } from "../destination";
import { usePickDestination } from "../hooks";

interface DestinationPickerButtonProps {
  kind: DestinationPickKind;
  /** Passed straight through to the backend as the dialog's starting path. */
  startIn: string | null;
  /** Called with the chosen path. Never called on cancel. */
  onPicked: (path: string) => void;
  /** Called when the dialog itself failed; the caller decides where to show it. */
  onError: (error: AppError) => void;
  /** Accessible name. Required wherever more than one picker is on screen. */
  label?: string;
  /** Called just before the backend is asked to open the dialog -- the caller's chance to clear a stale error from a previous pick. */
  onPickStart?: () => void;
}

/**
 * The "Edit…" button beside a destination text field (UX_SPEC §12). It opens
 * the native folder picker or save dialog through the backend and reports the
 * result to its owner; it never changes the field itself, so a cancelled
 * dialog cannot touch what the user typed.
 */
export function DestinationPickerButton({
  kind,
  startIn,
  onPicked,
  onError,
  label,
  onPickStart,
}: DestinationPickerButtonProps) {
  const pick = usePickDestination();
  return (
    <Button
      type="button"
      variant="outline"
      aria-label={label ?? PICKER_BUTTON_NAMES[kind]}
      disabled={pick.isPending}
      onClick={() => {
        onPickStart?.();
        pick.mutate(
          { kind, startIn },
          {
            onSuccess: (path) => {
              if (path !== null) onPicked(path);
            },
            onError: (e) => onError(toAppError(e)),
          },
        );
      }}
    >
      <FolderOpen aria-hidden="true" /> Edit…
    </Button>
  );
}
