import { FolderOpen } from "lucide-react";
import { useEffect, useRef } from "react";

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
  const buttonRef = useRef<HTMLButtonElement>(null);
  // The button is still `disabled` -- and so unfocusable -- at the moment a
  // pick settles: `disabled` only clears once this re-renders from
  // `pick.isPending` going false, and that hasn't committed yet inside the
  // `onSuccess`/`onError` callbacks below. Requesting the focus here and
  // granting it once the button is actually focusable again (the effect
  // below) avoids that race, rather than calling `.focus()` on a button
  // that's still disabled.
  const wantsFocus = useRef(false);
  useEffect(() => {
    if (!pick.isPending && wantsFocus.current) {
      wantsFocus.current = false;
      buttonRef.current?.focus();
    }
  }, [pick.isPending]);
  return (
    <Button
      ref={buttonRef}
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
              // A path is handed to the caller, which focuses the field it
              // just filled in; a cancelled pick (`null`) has nowhere else
              // for focus to go, so it comes back here.
              if (path !== null) {
                onPicked(path);
              } else {
                wantsFocus.current = true;
              }
            },
            onError: (e) => {
              onError(toAppError(e));
              wantsFocus.current = true;
            },
          },
        );
      }}
    >
      <FolderOpen aria-hidden="true" /> Edit…
    </Button>
  );
}
