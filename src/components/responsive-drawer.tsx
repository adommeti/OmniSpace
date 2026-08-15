import type { ReactNode } from "react";

import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet";
import { cn } from "@/lib/utils";

interface ResponsiveDrawerProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** When true the drawer docks inline as an `aside`; otherwise it is a slide-over sheet. */
  inline: boolean;
  title: string;
  description?: string;
  side?: "left" | "right";
  /** Inline width class, e.g. `w-[380px]`. */
  inlineClassName?: string;
  /** Header actions rendered next to the title. */
  actions?: ReactNode;
  children: ReactNode;
}

/**
 * Panel that is docked on large desktops and becomes a sheet on narrower ones
 * (UX_SPEC.md §3). Used by the AI panel and, later, the explorer tree.
 */
export function ResponsiveDrawer({
  open,
  onOpenChange,
  inline,
  title,
  description,
  side = "right",
  inlineClassName,
  actions,
  children,
}: ResponsiveDrawerProps) {
  if (inline) {
    if (!open) return null;
    return (
      <aside
        aria-label={title}
        data-slot="responsive-drawer"
        data-mode="inline"
        className={cn(
          "bg-sidebar flex h-full min-h-0 shrink-0 flex-col",
          side === "right" ? "border-l" : "border-r",
          inlineClassName ?? "w-[380px]",
        )}
      >
        <div className="flex items-start justify-between gap-2 border-b p-3">
          <div className="min-w-0">
            <h2 className="truncate text-sm font-semibold">{title}</h2>
            {description && <p className="text-muted-foreground truncate text-xs">{description}</p>}
          </div>
          <div className="flex shrink-0 items-center gap-1">{actions}</div>
        </div>
        <div className="min-h-0 flex-1 overflow-auto">{children}</div>
      </aside>
    );
  }

  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent side={side} className="gap-0 p-0" data-mode="sheet">
        <SheetHeader className="pr-10">
          <SheetTitle>{title}</SheetTitle>
          {description ? (
            <SheetDescription>{description}</SheetDescription>
          ) : (
            <SheetDescription className="sr-only">{title}</SheetDescription>
          )}
          {actions && <div className="mt-1 flex items-center gap-1">{actions}</div>}
        </SheetHeader>
        <div className="min-h-0 flex-1 overflow-auto">{children}</div>
      </SheetContent>
    </Sheet>
  );
}
