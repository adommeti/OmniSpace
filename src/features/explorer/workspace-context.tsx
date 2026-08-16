import { createContext, useCallback, useContext, useMemo, useState, type ReactNode } from "react";

import type { WorkspaceView } from "@/app/routes";
import type { ScanSummary } from "@/lib/tauri";

import type { FilesFilter, SizeMode, WorkspaceState } from "./workspace-state";

export interface WorkspaceContextValue {
  scan: ScanSummary;
  state: WorkspaceState;
  /** Fixed reference instant (unix ms) so age queries are stable/cacheable while the workspace is open. */
  nowMs: number;
  update: (patch: Partial<WorkspaceState>) => void;
  setView: (view: WorkspaceView) => void;
  setScope: (scopeId: number | null) => void;
  setSizeMode: (mode: SizeMode) => void;
  setFilter: (next: FilesFilter | ((prev: FilesFilter) => FilesFilter)) => void;
  /** Analytics → grid drill-through: switch to Files with a merged filter. */
  drillToFiles: (patch: FilesFilter, scopeId?: number | null) => void;
}

const WorkspaceContext = createContext<WorkspaceContextValue | null>(null);

interface WorkspaceProviderProps {
  scan: ScanSummary;
  state: WorkspaceState;
  onStateChange: (next: WorkspaceState) => void;
  children: ReactNode;
}

export function WorkspaceProvider({
  scan,
  state,
  onStateChange,
  children,
}: WorkspaceProviderProps) {
  // Quantised to the minute: identical requests across re-renders hit the query cache.
  const [nowMs] = useState(() => Math.floor(Date.now() / 60_000) * 60_000);

  const update = useCallback(
    (patch: Partial<WorkspaceState>) => onStateChange({ ...state, ...patch }),
    [state, onStateChange],
  );

  const value = useMemo<WorkspaceContextValue>(
    () => ({
      scan,
      state,
      nowMs,
      update,
      setView: (view) => update({ view, page: 0 }),
      setScope: (scopeId) => update({ scopeId, page: 0 }),
      setSizeMode: (sizeMode) => update({ sizeMode }),
      setFilter: (next) =>
        update({ filter: typeof next === "function" ? next(state.filter) : next, page: 0 }),
      drillToFiles: (patch, scopeId) =>
        update({
          view: "files",
          filter: { ...state.filter, ...patch },
          page: 0,
          ...(scopeId !== undefined ? { scopeId } : {}),
        }),
    }),
    [scan, state, nowMs, update],
  );

  return <WorkspaceContext.Provider value={value}>{children}</WorkspaceContext.Provider>;
}

// eslint-disable-next-line react-refresh/only-export-components -- hook co-located with its provider
export function useWorkspace(): WorkspaceContextValue {
  const ctx = useContext(WorkspaceContext);
  if (!ctx) throw new Error("useWorkspace must be used inside <WorkspaceProvider>");
  return ctx;
}
