import { createContext, useContext } from "react";

export interface ShellContextValue {
  aiOpen: boolean;
  setAiOpen: (open: boolean) => void;
  navExpanded: boolean;
  setNavExpanded: (expanded: boolean) => void;
}

export const ShellContext = createContext<ShellContextValue | null>(null);

export function useShell(): ShellContextValue {
  const ctx = useContext(ShellContext);
  if (!ctx) throw new Error("useShell must be used inside <AppShell>");
  return ctx;
}
