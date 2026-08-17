import { ArrowUpRight } from "lucide-react";

import { badgeVariants } from "@/components/ui/badge";
import type { ToolInvocation } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import type { AppRoute } from "@/app/routes";
import { chipToRoute } from "../chip-route";

interface ToolChipsProps {
  tools: ToolInvocation[];
  onNavigate?: (route: AppRoute) => void;
}

/**
 * The query chips beneath an answer (UX_SPEC §11: "show tool/query chips such
 * as 'Owner analysis · 365d'" and "support links that navigate to the related
 * folder/filter").
 *
 * A chip whose route does not validate renders as a static label. It still
 * tells the user which query the answer came from, which is the point; it just
 * does not offer a link that goes nowhere.
 */
export function ToolChips({ tools, onNavigate }: ToolChipsProps) {
  if (tools.length === 0) return null;
  return (
    <ul className="mt-2 flex flex-wrap gap-1.5" aria-label="Queries used for this answer">
      {tools.map((invocation, index) => {
        const chip = invocation.chip;
        const route = chip && onNavigate ? chipToRoute(chip) : null;
        const label = chip?.label ?? invocation.tool;
        const key = `${invocation.tool}-${index}`;
        const shared = cn(
          badgeVariants({ variant: "secondary" }),
          "max-w-full gap-1 font-normal",
          route && "hover:bg-secondary/70 cursor-pointer",
        );
        return (
          <li key={key} className="min-w-0">
            {route ? (
              <button type="button" className={shared} onClick={() => onNavigate?.(route)}>
                <span className="truncate">{label}</span>
                <ArrowUpRight className="size-3 shrink-0" aria-hidden="true" />
                <span className="sr-only">— open this view</span>
              </button>
            ) : (
              <span className={shared}>
                <span className="truncate">{label}</span>
              </span>
            )}
          </li>
        );
      })}
    </ul>
  );
}
