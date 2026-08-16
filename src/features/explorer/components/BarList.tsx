import type { ReactNode } from "react";

import { cn } from "@/lib/utils";

export interface BarListItem {
  key: string;
  label: ReactNode;
  /** Accessible name for the row (defaults to label when it is a string). */
  name?: string;
  value: number;
  valueLabel: string;
  detail?: ReactNode;
  color?: string;
  onSelect?: () => void;
  selected?: boolean;
}

interface BarListProps {
  items: BarListItem[];
  /** Denominator; defaults to the largest value. */
  max?: number;
  ariaLabel: string;
  className?: string;
  dense?: boolean;
}

/**
 * Horizontal ranking bars (extensions, ages, owners). Rendered as a list of
 * buttons so every bar is keyboard-selectable; the visual bar is decorative.
 */
export function BarList({ items, max, ariaLabel, className, dense }: BarListProps) {
  const denominator = max ?? Math.max(1, ...items.map((i) => i.value));
  return (
    <ul
      aria-label={ariaLabel}
      className={cn("flex flex-col", dense ? "gap-0.5" : "gap-1", className)}
    >
      {items.map((item) => {
        const fraction = Math.max(0, Math.min(1, item.value / denominator));
        const Tag = item.onSelect ? "button" : "div";
        return (
          <li key={item.key}>
            <Tag
              type={item.onSelect ? "button" : undefined}
              onClick={item.onSelect}
              aria-pressed={item.onSelect ? item.selected : undefined}
              aria-label={item.name ?? (typeof item.label === "string" ? item.label : undefined)}
              className={cn(
                "focus-visible:ring-ring/50 relative flex w-full min-w-0 items-center gap-2 rounded-md px-2 text-left text-xs outline-none focus-visible:ring-[3px]",
                dense ? "h-7" : "h-8",
                item.onSelect && "hover:bg-accent/60 cursor-pointer",
                item.selected && "bg-secondary",
              )}
            >
              <span
                aria-hidden="true"
                className="absolute inset-y-1 left-0 rounded-md opacity-20"
                style={{
                  width: `${fraction * 100}%`,
                  backgroundColor: item.color ?? "var(--chart-1)",
                }}
              />
              <span className="relative min-w-0 flex-1 truncate">{item.label}</span>
              {item.detail && (
                <span className="text-muted-foreground relative hidden shrink-0 truncate sm:inline">
                  {item.detail}
                </span>
              )}
              <span className="relative w-24 shrink-0 text-right tabular-nums">
                {item.valueLabel}
              </span>
            </Tag>
          </li>
        );
      })}
    </ul>
  );
}
