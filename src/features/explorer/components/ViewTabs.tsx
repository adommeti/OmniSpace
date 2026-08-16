import {
  AlertTriangle,
  Clock,
  FileType2,
  LayoutDashboard,
  LayoutGrid,
  Table2,
  Users,
  type LucideIcon,
} from "lucide-react";

import type { WorkspaceView } from "@/app/routes";
import { cn } from "@/lib/utils";

interface ViewDescriptor {
  id: WorkspaceView;
  label: string;
  icon: LucideIcon;
}

const VIEW_DESCRIPTORS: readonly ViewDescriptor[] = [
  { id: "overview", label: "Overview", icon: LayoutDashboard },
  { id: "files", label: "Files", icon: Table2 },
  { id: "treemap", label: "Treemap", icon: LayoutGrid },
  { id: "extensions", label: "Extensions", icon: FileType2 },
  { id: "age", label: "Age", icon: Clock },
  { id: "owners", label: "Owners", icon: Users },
  { id: "errors", label: "Errors", icon: AlertTriangle },
];

interface ViewTabsProps {
  value: WorkspaceView;
  onChange: (view: WorkspaceView) => void;
  /** Badge counts (e.g. errors). */
  counts?: Partial<Record<WorkspaceView, number>>;
  className?: string;
}

/** Workspace view switcher; arrow keys move between tabs (WAI-ARIA tabs). */
export function ViewTabs({ value, onChange, counts, className }: ViewTabsProps) {
  const onKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    const index = VIEW_DESCRIPTORS.findIndex((v) => v.id === value);
    let next: number;
    if (event.key === "ArrowRight") next = (index + 1) % VIEW_DESCRIPTORS.length;
    else if (event.key === "ArrowLeft")
      next = (index - 1 + VIEW_DESCRIPTORS.length) % VIEW_DESCRIPTORS.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = VIEW_DESCRIPTORS.length - 1;
    else return;
    event.preventDefault();
    const target = VIEW_DESCRIPTORS[next];
    if (target) {
      onChange(target.id);
      (
        event.currentTarget.querySelector(`[data-view="${target.id}"]`) as HTMLElement | null
      )?.focus();
    }
  };

  return (
    <div
      role="tablist"
      aria-label="Workspace views"
      className={cn("flex min-w-0 items-center gap-0.5 overflow-x-auto", className)}
      onKeyDown={onKeyDown}
    >
      {VIEW_DESCRIPTORS.map(({ id, label, icon: Icon }) => {
        const active = id === value;
        const count = counts?.[id];
        return (
          <button
            key={id}
            type="button"
            role="tab"
            data-view={id}
            aria-selected={active}
            aria-controls={`workspace-view-${id}`}
            id={`workspace-tab-${id}`}
            tabIndex={active ? 0 : -1}
            aria-label={label}
            onClick={() => onChange(id)}
            className={cn(
              "focus-visible:ring-ring/50 flex h-8 shrink-0 items-center gap-1.5 rounded-md px-2.5 text-xs font-medium outline-none focus-visible:ring-[3px]",
              active
                ? "bg-secondary text-secondary-foreground"
                : "text-muted-foreground hover:bg-accent/60 hover:text-foreground",
            )}
          >
            <Icon aria-hidden="true" className="size-3.5" />
            <span className="hidden md:inline">{label}</span>
            {count !== undefined && count > 0 && (
              <span
                className={cn(
                  "rounded-full px-1.5 text-[10px] tabular-nums",
                  id === "errors"
                    ? "bg-warning/25 text-warning-foreground dark:text-warning"
                    : "bg-muted",
                )}
              >
                {count > 999 ? "999+" : count}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}
