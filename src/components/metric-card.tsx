import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

import { cn } from "@/lib/utils";

interface MetricCardProps {
  label: string;
  value: ReactNode;
  /** Secondary line, e.g. delta or breakdown. */
  hint?: ReactNode;
  icon?: LucideIcon;
  /** Marks the value as provisional (partial scan data). */
  provisional?: boolean;
  className?: string;
}

/** Dense KPI tile. Number uses tabular figures; label is the accessible name. */
export function MetricCard({
  label,
  value,
  hint,
  icon: Icon,
  provisional = false,
  className,
}: MetricCardProps) {
  return (
    <div
      data-slot="metric-card"
      className={cn("bg-card flex min-w-0 flex-col gap-0.5 rounded-lg border px-3 py-2", className)}
    >
      <div className="text-muted-foreground flex items-center justify-between gap-2 text-xs">
        <span className="truncate">{label}</span>
        {provisional ? (
          <span
            className="shrink-0 text-[10px] font-medium tracking-wide uppercase"
            title="Provisional: the scan is still running"
          >
            <span className="hidden @[9rem]:inline">provisional</span>
            <span aria-hidden="true" className="@[9rem]:hidden">
              ≈
            </span>
            <span className="sr-only @[9rem]:hidden">provisional</span>
          </span>
        ) : (
          Icon && <Icon className="size-3.5 shrink-0" aria-hidden="true" />
        )}
      </div>
      <div className="truncate text-lg font-semibold tracking-tight tabular-nums">{value}</div>
      {hint && (
        <div
          className="text-muted-foreground truncate text-xs"
          title={typeof hint === "string" ? hint : undefined}
        >
          {hint}
        </div>
      )}
    </div>
  );
}
