import { FolderOpen } from "lucide-react";

import { Button } from "@/components/ui/button";
import type { AppError, DestinationPickKind } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import { usePickDestination } from "../hooks";

/** Accessible names; the visible label is the same "Edit…" for both. */
export const PICKER_BUTTON_NAMES: Record<DestinationPickKind, string> = {
  folder: "Edit destination folder",
  archive: "Edit archive file",
};

interface DestinationPickerButtonProps {
  kind: DestinationPickKind;
  /** Passed straight through to the backend as the dialog's starting path. */
  startIn: string | null;
  /** Called with the chosen path. Never called on cancel. */
  onPicked: (path: string) => void;
  /** Called when the dialog itself failed; the caller decides where to show it. */
  onError: (error: AppError) => void;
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
}: DestinationPickerButtonProps) {
  const pick = usePickDestination();
  return (
    <Button
      type="button"
      variant="outline"
      aria-label={PICKER_BUTTON_NAMES[kind]}
      disabled={pick.isPending}
      onClick={() =>
        pick.mutate(
          { kind, startIn },
          {
            onSuccess: (path) => {
              if (path !== null) onPicked(path);
            },
            onError: (e) => onError(toAppError(e)),
          },
        )
      }
    >
      <FolderOpen aria-hidden="true" /> Edit…
    </Button>
  );
}
