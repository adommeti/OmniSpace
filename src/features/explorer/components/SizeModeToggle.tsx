import { cn } from "@/lib/utils";

import { SIZE_MODE_LABELS } from "../size";
import { SIZE_MODES, type SizeMode } from "../workspace-state";

interface SizeModeToggleProps {
  value: SizeMode;
  onChange: (mode: SizeMode) => void;
  /** Allocated size is unknown for the whole scan (network share, Quick profile). */
  allocatedAvailable: boolean;
  className?: string;
}

/** Global logical/allocated switch (UX_SPEC §6). Segmented radio group. */
export function SizeModeToggle({
  value,
  onChange,
  allocatedAvailable,
  className,
}: SizeModeToggleProps) {
  return (
    <div
      role="radiogroup"
      aria-label="Size mode"
      className={cn("bg-muted inline-flex h-8 shrink-0 items-center rounded-md p-0.5", className)}
    >
      {SIZE_MODES.map((mode) => {
        const active = mode === value;
        const disabledHint =
          mode === "allocated" && !allocatedAvailable
            ? "Allocated size was not collected for this scan"
            : undefined;
        return (
          <button
            key={mode}
            type="button"
            role="radio"
            aria-checked={active}
            title={disabledHint}
            onClick={() => onChange(mode)}
            className={cn(
              "focus-visible:ring-ring/50 h-7 rounded-[5px] px-2.5 text-xs font-medium outline-none focus-visible:ring-[3px]",
              active
                ? "bg-background text-foreground shadow-xs"
                : "text-muted-foreground hover:text-foreground",
            )}
          >
            {SIZE_MODE_LABELS[mode]}
            {disabledHint && (
              <span aria-hidden="true" className="ml-1">
                ⚠
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}
