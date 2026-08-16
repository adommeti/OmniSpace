import { ChevronRight, Home } from "lucide-react";
import { Fragment } from "react";

import { Button } from "@/components/ui/button";
import type { NodeEntry } from "@/lib/tauri";
import { cn } from "@/lib/utils";

interface ScopeBreadcrumbProps {
  rootLabel: string;
  /** Root-to-scope chain (from `get_node_ancestry`); `undefined` while loading. */
  ancestry: NodeEntry[] | undefined;
  scopeId: number | null;
  loading?: boolean;
  onSelect: (scopeId: number | null) => void;
  className?: string;
}

const MAX_VISIBLE = 4;

/** Scope path as clickable segments; long chains collapse their middle. */
export function ScopeBreadcrumb({
  rootLabel,
  ancestry,
  scopeId,
  loading,
  onSelect,
  className,
}: ScopeBreadcrumbProps) {
  // Ancestry starts with the scan root node (depth 0); we render it as the scan itself.
  const segments = (ancestry ?? []).filter((e) => e.node.depth > 0);
  const collapsed = segments.length > MAX_VISIBLE;
  const visible = collapsed ? segments.slice(segments.length - (MAX_VISIBLE - 1)) : segments;
  const hidden = collapsed ? segments.slice(0, segments.length - (MAX_VISIBLE - 1)) : [];
  const atRoot = scopeId === null || scopeId === 1;

  return (
    <nav aria-label="Scope" className={cn("flex min-w-0 items-center gap-0.5 text-sm", className)}>
      <Button
        variant="ghost"
        size="sm"
        className={cn("h-7 max-w-[16rem] shrink px-2", atRoot && "font-semibold")}
        aria-current={atRoot ? "location" : undefined}
        onClick={() => onSelect(null)}
      >
        <Home aria-hidden="true" className="size-3.5 shrink-0" />
        <span className="truncate">{rootLabel}</span>
      </Button>
      {hidden.length > 0 && (
        <>
          <ChevronRight aria-hidden="true" className="text-muted-foreground size-3.5 shrink-0" />
          <details className="relative">
            <summary
              className="text-muted-foreground hover:text-foreground cursor-pointer list-none rounded px-1.5 py-0.5 text-xs select-none"
              aria-label={`${hidden.length} collapsed folders`}
            >
              …
            </summary>
            <ul className="bg-popover text-popover-foreground absolute top-full left-0 z-20 mt-1 max-h-64 min-w-48 overflow-auto rounded-md border p-1 shadow-md">
              {hidden.map((entry) => (
                <li key={entry.node.nodeId}>
                  <button
                    type="button"
                    className="hover:bg-accent w-full truncate rounded px-2 py-1 text-left text-xs"
                    onClick={() => onSelect(entry.node.nodeId)}
                    title={entry.node.displayPath}
                  >
                    {entry.node.name}
                  </button>
                </li>
              ))}
            </ul>
          </details>
        </>
      )}
      {visible.map((entry, index) => {
        const last = index === visible.length - 1;
        return (
          <Fragment key={entry.node.nodeId}>
            <ChevronRight aria-hidden="true" className="text-muted-foreground size-3.5 shrink-0" />
            <Button
              variant="ghost"
              size="sm"
              className={cn("h-7 max-w-[14rem] shrink px-2", last && "font-semibold")}
              aria-current={last ? "location" : undefined}
              title={entry.node.displayPath}
              onClick={() => onSelect(entry.node.nodeId)}
            >
              <span className="truncate">{entry.node.name}</span>
            </Button>
          </Fragment>
        );
      })}
      {!atRoot && loading && segments.length === 0 && (
        <>
          <ChevronRight aria-hidden="true" className="text-muted-foreground size-3.5 shrink-0" />
          <span className="text-muted-foreground text-xs" aria-live="polite">
            Loading…
          </span>
        </>
      )}
    </nav>
  );
}
