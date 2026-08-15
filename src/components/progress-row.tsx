import type { ReactNode } from "react";

import { Progress } from "@/components/ui/progress";
import { cn } from "@/lib/utils";

interface ProgressRowProps {
  /** Accessible name for the bar, e.g. "Scan progress for D:\Data". */
  label: string;
  /** 0–100 or null for indeterminate. */
  value: number | null;
  /** Left caption (phase). */
  caption?: ReactNode;
  /** Right caption (counts, ETA). */
  detail?: ReactNode;
  tone?: "default" | "success" | "warning" | "destructive";
  className?: string;
}

/** Compact labelled progress bar used in scan cards and operation lists. */
export function ProgressRow({
  label,
  value,
  caption,
  detail,
  tone = "default",
  className,
}: ProgressRowProps) {
  return (
    <div data-slot="progress-row" className={cn("flex flex-col gap-1", className)}>
      {(caption || detail) && (
        <div className="text-muted-foreground flex items-center justify-between gap-2 text-xs">
          <span className="truncate">{caption}</span>
          <span className="shrink-0 tabular-nums">{detail}</span>
        </div>
      )}
      <Progress value={value} tone={tone} aria-label={label} />
    </div>
  );
}
