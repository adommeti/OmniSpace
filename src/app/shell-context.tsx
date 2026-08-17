import { createContext, useContext } from "react";

import type { AppRoute } from "./routes";

export interface ShellContextValue {
  aiOpen: boolean;
  setAiOpen: (open: boolean) => void;
  navExpanded: boolean;
  setNavExpanded: (expanded: boolean) => void;
  /**
   * Full-route navigation, not just a route id.
   *
   * The AI panel is mounted in the shell, outside the router, but its tool
   * chips address a scan, a view and a filter (`#/scans/<id>/files?ext=iso`).
   * A route-id-only navigator cannot express that, so the shell carries the
   * real one (ADR-007 decision 4).
   */
  navigate: (route: AppRoute) => void;
  /** The route currently rendered, so the panel knows what "here" means. */
  route: AppRoute;
}

export const ShellContext = createContext<ShellContextValue | null>(null);

export function useShell(): ShellContextValue {
  const ctx = useContext(ShellContext);
  if (!ctx) throw new Error("useShell must be used inside <AppShell>");
  return ctx;
}
