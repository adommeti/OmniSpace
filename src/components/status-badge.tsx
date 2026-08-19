import { cva } from "class-variance-authority";
import { Download, type LucideIcon } from "lucide-react";

import type { ScanSource, ScanState } from "@/lib/tauri";
import { SCAN_STATE_DESCRIPTORS } from "@/lib/scan-state";
import { cn } from "@/lib/utils";

import type { StatusTone } from "@/lib/scan-state";

export type { StatusTone };

const statusBadgeVariants = cva(
  "inline-flex h-5 shrink-0 items-center gap-1 rounded-md border px-1.5 text-[11px] leading-none font-medium whitespace-nowrap [&>svg]:size-3",
  {
    variants: {
      tone: {
        neutral: "border-border bg-muted text-muted-foreground",
        info: "border-info/30 bg-info/10 text-info-foreground dark:text-info",
        success: "border-success/30 bg-success/10 text-success-foreground dark:text-success",
        warning: "border-warning/40 bg-warning/15 text-warning-foreground dark:text-warning",
        destructive: "border-destructive/30 bg-destructive/10 text-destructive",
      },
    },
    defaultVariants: { tone: "neutral" },
  },
);

interface StatusBadgeProps {
  tone?: StatusTone;
  icon?: LucideIcon;
  spinning?: boolean;
  className?: string;
  children: React.ReactNode;
}

export function StatusBadge({
  tone = "neutral",
  icon: Icon,
  spinning = false,
  className,
  children,
}: StatusBadgeProps) {
  return (
    <span data-slot="status-badge" className={cn(statusBadgeVariants({ tone }), className)}>
      {Icon && <Icon aria-hidden="true" className={cn(spinning && "animate-spin")} />}
      {children}
    </span>
  );
}

export function ScanStateBadge({ state, className }: { state: ScanState; className?: string }) {
  const d = SCAN_STATE_DESCRIPTORS[state];
  return (
    <StatusBadge tone={d.tone} icon={d.icon} spinning={d.spinning} className={className}>
      {d.label}
    </StatusBadge>
  );
}

export function ScanSourceBadge({ source }: { source: ScanSource }) {
  if (source !== "imported") return null;
  return (
    <StatusBadge tone="neutral" icon={Download}>
      Imported snapshot
    </StatusBadge>
  );
}
