import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";

import { cn } from "@/lib/utils";

interface StatePanelProps {
  icon: LucideIcon;
  title: string;
  description?: ReactNode;
  action?: ReactNode;
  tone?: "neutral" | "destructive" | "warning";
  role?: "status" | "alert";
  compact?: boolean;
  className?: string;
}

/** Shared layout for empty/error/permission states. */
export function StatePanel({
  icon: Icon,
  title,
  description,
  action,
  tone = "neutral",
  role = "status",
  compact = false,
  className,
}: StatePanelProps) {
  return (
    <div
      role={role}
      data-slot="state-panel"
      className={cn(
        "flex flex-col items-center justify-center gap-2 rounded-lg border border-dashed text-center",
        compact ? "px-4 py-6" : "px-6 py-10",
        tone === "destructive" && "border-destructive/40",
        tone === "warning" && "border-warning/50",
        className,
      )}
    >
      <Icon
        aria-hidden="true"
        className={cn(
          "size-6",
          tone === "neutral" && "text-muted-foreground",
          tone === "destructive" && "text-destructive",
          tone === "warning" && "text-warning-foreground dark:text-warning",
        )}
      />
      <p className="text-sm font-medium">{title}</p>
      {description && (
        <div className="text-muted-foreground max-w-md text-xs text-balance">{description}</div>
      )}
      {action && <div className="mt-2 flex flex-wrap justify-center gap-2">{action}</div>}
    </div>
  );
}
