import { AlertTriangle } from "lucide-react";
import type { ReactNode } from "react";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";

export type ConfirmSeverity = "neutral" | "warning" | "destructive";

interface ConfirmDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  description?: ReactNode;
  /** Item summary or extra detail rendered between description and actions. */
  children?: ReactNode;
  confirmLabel?: string;
  cancelLabel?: string;
  severity?: ConfirmSeverity;
  /** Disable confirm until the caller's own precondition is met (e.g. typed confirmation). */
  confirmDisabled?: boolean;
  pending?: boolean;
  onConfirm: () => void;
}

/**
 * Shared confirmation foundation (`.claude/rules/frontend.md`: destructive
 * actions must use shared confirmation components). Severity drives visual
 * treatment so Recycle/Quarantine and Permanent Delete never look identical.
 */
export function ConfirmDialog({
  open,
  onOpenChange,
  title,
  description,
  children,
  confirmLabel = "Confirm",
  cancelLabel = "Cancel",
  severity = "neutral",
  confirmDisabled = false,
  pending = false,
  onConfirm,
}: ConfirmDialogProps) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent showClose={false} data-severity={severity}>
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            {severity !== "neutral" && (
              <AlertTriangle
                aria-hidden="true"
                className={
                  severity === "destructive"
                    ? "text-destructive size-4"
                    : "text-warning-foreground dark:text-warning size-4"
                }
              />
            )}
            {title}
          </DialogTitle>
          {description && <DialogDescription>{description}</DialogDescription>}
        </DialogHeader>
        {children}
        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)} disabled={pending}>
            {cancelLabel}
          </Button>
          <Button
            variant={severity === "destructive" ? "destructive" : "default"}
            onClick={onConfirm}
            disabled={confirmDisabled || pending}
          >
            {confirmLabel}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
