import * as React from "react";

import { cn } from "@/lib/utils";

interface ProgressProps extends Omit<React.ComponentProps<"div">, "children"> {
  /** 0–100. `null` renders an indeterminate bar. */
  value: number | null;
  tone?: "default" | "success" | "warning" | "destructive";
  /** Accessible name; required because the bar has no visible text. */
  "aria-label": string;
}

const toneClass = {
  default: "bg-primary",
  success: "bg-success",
  warning: "bg-warning",
  destructive: "bg-destructive",
} as const;

/** Accessible progress bar built on native ARIA (no library dependency). */
function Progress({ value, tone = "default", className, ...props }: ProgressProps) {
  const clamped = value === null ? null : Math.min(100, Math.max(0, value));
  return (
    <div
      role="progressbar"
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={clamped === null ? undefined : Math.round(clamped)}
      aria-valuetext={clamped === null ? "In progress" : `${Math.round(clamped)}%`}
      data-slot="progress"
      className={cn("bg-muted relative h-1.5 w-full overflow-hidden rounded-full", className)}
      {...props}
    >
      <div
        data-slot="progress-indicator"
        className={cn(
          "h-full rounded-full transition-[width]",
          toneClass[tone],
          clamped === null && "w-1/3 animate-pulse",
        )}
        style={clamped === null ? undefined : { width: `${clamped}%` }}
      />
    </div>
  );
}

export { Progress };
