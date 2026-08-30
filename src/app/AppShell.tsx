import { Bot, Moon, PanelLeftClose, PanelLeftOpen, Sun } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import type { ReactNode } from "react";

import { ResponsiveDrawer } from "@/components/responsive-drawer";
import { Button } from "@/components/ui/button";
import { Tooltip, TooltipContent, TooltipProvider, TooltipTrigger } from "@/components/ui/tooltip";
import { ShellAiPanel } from "@/features/ai";
import { BREAKPOINTS, useMediaQuery } from "@/hooks/use-media-query";
import { cn } from "@/lib/utils";

import { visibleNavItems, type NavItem, type RouteId } from "./navigation";
import { RouteAnnouncer } from "./route-announcer";
import type { AppRoute } from "./routes";
import { ShellContext, type ShellContextValue } from "./shell-context";
import { useTheme } from "./theme";

const NAV_STORAGE_KEY = "omnispace.nav.expanded";

interface AppShellProps {
  route: AppRoute;
  onNavigate: (route: RouteId) => void;
  /** Full-route navigation, for the AI panel's tool chips. */
  onNavigateRoute: (route: AppRoute) => void;
  children: ReactNode;
}

function readNavPreference(): boolean | null {
  try {
    const raw = window.localStorage.getItem(NAV_STORAGE_KEY);
    return raw === null ? null : raw === "1";
  } catch {
    return null;
  }
}

/**
 * Application shell (UX_SPEC.md §3):
 * - primary navigation rail: icon-only below 1200px, expanded above, user override persisted;
 * - top command bar: page title, AI toggle, theme toggle;
 * - content viewport (only scrolling region);
 * - AI panel docked inline ≥1600px, slide-over sheet below.
 */
export function AppShell({ route, onNavigate, onNavigateRoute, children }: AppShellProps) {
  const active = route.id;
  const { resolved, toggle } = useTheme();
  const isStandard = useMediaQuery(BREAKPOINTS.standard);
  const isLarge = useMediaQuery(BREAKPOINTS.large);
  const [navOverride, setNavOverride] = useState<boolean | null>(readNavPreference);
  const [aiOpen, setAiOpen] = useState(false);

  const navExpanded = navOverride ?? isStandard;

  const setNavExpanded = useCallback((expanded: boolean) => {
    setNavOverride(expanded);
    try {
      window.localStorage.setItem(NAV_STORAGE_KEY, expanded ? "1" : "0");
    } catch {
      // ignore persistence failure
    }
  }, []);

  // Keyboard: Ctrl/Cmd+B toggles navigation, Ctrl/Cmd+J toggles the AI panel.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!(e.ctrlKey || e.metaKey)) return;
      if (e.key === "b") {
        e.preventDefault();
        setNavExpanded(!navExpanded);
      } else if (e.key === "j") {
        e.preventDefault();
        setAiOpen((v) => !v);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [navExpanded, setNavExpanded]);

  const shell = useMemo<ShellContextValue>(
    () => ({ aiOpen, setAiOpen, navExpanded, setNavExpanded, navigate: onNavigateRoute, route }),
    [aiOpen, navExpanded, setNavExpanded, onNavigateRoute, route],
  );

  const items = visibleNavItems(import.meta.env.DEV);
  const activeItem = items.find((item) => item.id === active);
  const title = activeItem?.label ?? "OmniSpace AI";

  return (
    <ShellContext.Provider value={shell}>
      <TooltipProvider delayDuration={300}>
        <div className="bg-background text-foreground flex h-full min-h-0">
          {/* First focusable element in the shell: lets keyboard users bypass up to
              8 nav items without tabbing through them on every page load. href="#main"
              keeps it a real, working link without JS; the click handler moves focus
              explicitly so it also works on a repeat click (fragment nav alone is a
              no-op when the hash doesn't change) and in jsdom, which doesn't emulate
              the browser's native focus-on-fragment-navigation behaviour. */}
          <a
            href="#main"
            onClick={(e) => {
              e.preventDefault();
              document.getElementById("main")?.focus();
            }}
            className="focus:bg-background focus:text-foreground focus-visible:ring-ring/50 sr-only focus:not-sr-only focus:absolute focus:top-2 focus:left-2 focus:z-50 focus:rounded-md focus:px-3 focus:py-2 focus:text-sm focus:font-medium focus:shadow-lg focus-visible:ring-[3px] focus-visible:outline-none"
          >
            Skip to main content
          </a>
          <NavRail
            items={items}
            active={active}
            expanded={navExpanded}
            onNavigate={onNavigate}
            onToggle={() => setNavExpanded(!navExpanded)}
          />

          <div className="flex min-w-0 flex-1 flex-col">
            <header
              role="banner"
              className="flex h-12 shrink-0 items-center justify-between gap-2 border-b px-3"
            >
              <div className="flex min-w-0 items-center gap-2">
                <h1 className="truncate text-sm font-semibold">{title}</h1>
                <RouteAnnouncer title={title} />
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <Button
                  variant={aiOpen ? "secondary" : "ghost"}
                  size="sm"
                  aria-pressed={aiOpen}
                  aria-controls="ai-panel"
                  onClick={() => setAiOpen(!aiOpen)}
                >
                  <Bot aria-hidden="true" />
                  <span className="hidden sm:inline">AI Analyst</span>
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  onClick={toggle}
                  aria-label={
                    resolved === "dark" ? "Switch to light theme" : "Switch to dark theme"
                  }
                >
                  {resolved === "dark" ? <Sun aria-hidden="true" /> : <Moon aria-hidden="true" />}
                </Button>
              </div>
            </header>

            <div className="flex min-h-0 flex-1">
              {/* tabIndex={-1}: not in tab order, but makes `#main` a valid focus
                  target so the skip link actually moves focus, not just scroll. */}
              <main
                id="main"
                tabIndex={-1}
                className="min-h-0 min-w-0 flex-1 overflow-auto p-4 focus:outline-none"
              >
                {children}
              </main>
              <div id="ai-panel" className="contents">
                <ResponsiveDrawer
                  open={aiOpen}
                  onOpenChange={setAiOpen}
                  inline={isLarge}
                  title="AI Analyst"
                  description="Read-only, grounded in scan queries"
                  inlineClassName="w-[380px] 2xl:w-[420px]"
                >
                  <ShellAiPanel />
                </ResponsiveDrawer>
              </div>
            </div>
          </div>
        </div>
      </TooltipProvider>
    </ShellContext.Provider>
  );
}

interface NavRailProps {
  items: NavItem[];
  active: RouteId;
  expanded: boolean;
  onNavigate: (route: RouteId) => void;
  onToggle: () => void;
}

function NavRail({ items, active, expanded, onNavigate, onToggle }: NavRailProps) {
  const primary = items.filter((i) => !i.secondary);
  const secondary = items.filter((i) => i.secondary);

  const renderItem = ({ id, label, icon: Icon }: NavItem) => {
    const isActive = id === active;
    const button = (
      <button
        type="button"
        onClick={() => onNavigate(id)}
        aria-current={isActive ? "page" : undefined}
        aria-label={label}
        className={cn(
          "focus-visible:ring-sidebar-ring/50 flex h-9 w-full items-center gap-3 rounded-md px-2.5 text-sm outline-none focus-visible:ring-[3px]",
          expanded ? "justify-start" : "justify-center",
          isActive
            ? "bg-sidebar-accent text-sidebar-accent-foreground font-medium"
            : "text-sidebar-foreground/80 hover:bg-sidebar-accent/60 hover:text-sidebar-foreground",
        )}
      >
        <Icon className="size-4 shrink-0" aria-hidden="true" />
        {expanded && <span className="truncate">{label}</span>}
      </button>
    );
    return (
      <li key={id}>
        {expanded ? (
          button
        ) : (
          <Tooltip>
            <TooltipTrigger asChild>{button}</TooltipTrigger>
            <TooltipContent side="right">{label}</TooltipContent>
          </Tooltip>
        )}
      </li>
    );
  };

  return (
    <nav
      aria-label="Primary"
      data-expanded={expanded}
      className={cn(
        "bg-sidebar text-sidebar-foreground flex shrink-0 flex-col border-r transition-[width] duration-150",
        // Collapsed rail: 64px, within UX_SPEC.md §3's 64–72px icon-rail range (was 56px/w-14).
        expanded ? "w-56" : "w-16",
      )}
    >
      <div
        className={cn(
          "flex h-12 items-center border-b px-3",
          expanded ? "justify-start" : "justify-center",
        )}
      >
        <span className="text-sm font-semibold tracking-tight" aria-hidden={!expanded}>
          {expanded ? "OmniSpace AI" : "OS"}
        </span>
        {!expanded && <span className="sr-only">OmniSpace AI</span>}
      </div>
      <ul className="flex flex-col gap-0.5 p-2">{primary.map(renderItem)}</ul>
      <div className="flex-1" />
      <ul className="flex flex-col gap-0.5 p-2">{secondary.map(renderItem)}</ul>
      <div className="border-t p-2">
        <Button
          variant="ghost"
          size="sm"
          className={cn("w-full", expanded ? "justify-start" : "justify-center px-0")}
          onClick={onToggle}
          aria-expanded={expanded}
          aria-label={expanded ? "Collapse navigation" : "Expand navigation"}
        >
          {expanded ? <PanelLeftClose aria-hidden="true" /> : <PanelLeftOpen aria-hidden="true" />}
          {expanded && <span>Collapse</span>}
        </Button>
      </div>
    </nav>
  );
}
