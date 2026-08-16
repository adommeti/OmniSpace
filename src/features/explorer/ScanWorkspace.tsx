import { PanelLeftOpen } from "lucide-react";
import { useCallback, useMemo, useState } from "react";

import type { WorkspaceView } from "@/app/routes";
import { Button } from "@/components/ui/button";
import {
  Sheet,
  SheetContent,
  SheetDescription,
  SheetHeader,
  SheetTitle,
} from "@/components/ui/sheet";
import { BREAKPOINTS, useMediaQuery } from "@/hooks/use-media-query";
import type { ScanSummary } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { AgeView } from "./components/AgeView";
import { DirectoryTree } from "./components/DirectoryTree";
import { ErrorsView } from "./components/ErrorsView";
import { ExtensionsView } from "./components/ExtensionsView";
import { FilesView } from "./components/FilesView";
import { OverviewView } from "./components/OverviewView";
import { OwnersView } from "./components/OwnersView";
import { ScopeBreadcrumb } from "./components/ScopeBreadcrumb";
import { SizeModeToggle } from "./components/SizeModeToggle";
import { TreemapView } from "./components/TreemapView";
import { ViewTabs } from "./components/ViewTabs";
import { useInvalidateOnScanSettled, useNodeAncestry, useScopeSummary } from "./hooks";
import { WorkspaceProvider, useWorkspace } from "./workspace-context";
import type { WorkspaceState } from "./workspace-state";

interface ScanWorkspaceProps {
  scan: ScanSummary;
  state: WorkspaceState;
  onStateChange: (next: WorkspaceState) => void;
  className?: string;
}

/**
 * Scan workspace (UX_SPEC §6): breadcrumb + view tabs + size toggle on top,
 * lazy tree on the left (docked ≥1280px, drawer below), one view in the main
 * area. State is owned by the route so scan/scope/view/filters restore.
 */
export function ScanWorkspace({ scan, state, onStateChange, className }: ScanWorkspaceProps) {
  useInvalidateOnScanSettled(scan);
  return (
    <WorkspaceProvider scan={scan} state={state} onStateChange={onStateChange}>
      <WorkspaceLayout className={className} />
    </WorkspaceProvider>
  );
}

function WorkspaceLayout({ className }: { className?: string }) {
  const { scan, state, setScope, setView, setSizeMode } = useWorkspace();
  const inlineTree = useMediaQuery(BREAKPOINTS.standard);
  const [treeOpen, setTreeOpen] = useState(false);
  const ancestry = useNodeAncestry(scan.scanId, state.scopeId);
  const rootSummary = useScopeSummary(scan.scanId, null);
  const allocatedAvailable = rootSummary.data
    ? rootSummary.data.allocatedUnknownCount === 0 || rootSummary.data.allocatedBytesKnown > 0
    : scan.allocatedBytes !== null;

  const onSelectScope = useCallback(
    (id: number | null) => {
      setScope(id);
      setTreeOpen(false);
    },
    [setScope],
  );

  const counts = useMemo(
    () => ({ errors: rootSummary.data?.errorCount ?? scan.errorCount }),
    [rootSummary.data?.errorCount, scan.errorCount],
  );

  const tree = <DirectoryTree />;

  return (
    <div
      className={cn("flex h-full min-h-0 flex-col gap-2", className)}
      data-testid="scan-workspace"
    >
      <div className="flex flex-wrap items-center gap-2">
        {!inlineTree && (
          <Button
            variant="outline"
            size="sm"
            className="h-8"
            onClick={() => setTreeOpen(true)}
            aria-label="Show folder tree"
            aria-expanded={treeOpen}
          >
            <PanelLeftOpen aria-hidden="true" />
            <span className="hidden sm:inline">Folders</span>
          </Button>
        )}
        <ScopeBreadcrumb
          rootLabel={scan.displayName}
          ancestry={ancestry.data}
          scopeId={state.scopeId}
          loading={ancestry.isPending}
          onSelect={onSelectScope}
          className="min-w-0 flex-1"
        />
        <SizeModeToggle
          value={state.sizeMode}
          onChange={setSizeMode}
          allocatedAvailable={allocatedAvailable}
        />
      </div>
      <ViewTabs value={state.view} onChange={setView} counts={counts} />

      <div className="flex min-h-0 flex-1 gap-3">
        {inlineTree && (
          <aside
            aria-label="Folder tree"
            className="bg-card flex w-[300px] shrink-0 flex-col overflow-hidden rounded-lg border 2xl:w-[340px]"
            data-testid="tree-pane"
            data-mode="inline"
          >
            {tree}
          </aside>
        )}
        <section
          id={`workspace-view-${state.view}`}
          role="tabpanel"
          aria-labelledby={`workspace-tab-${state.view}`}
          className={cn(
            "flex min-h-0 min-w-0 flex-1 flex-col",
            state.view === "files" || state.view === "treemap"
              ? "overflow-hidden"
              : "overflow-auto",
          )}
        >
          <ViewSwitch view={state.view} />
        </section>
      </div>

      {!inlineTree && (
        <Sheet open={treeOpen} onOpenChange={setTreeOpen}>
          <SheetContent side="left" className="flex w-[320px] flex-col p-0 sm:max-w-[360px]">
            <SheetHeader className="border-b p-3 text-left">
              <SheetTitle>Folder tree</SheetTitle>
              <SheetDescription className="truncate">{scan.displayPath}</SheetDescription>
            </SheetHeader>
            <div className="min-h-0 flex-1" data-testid="tree-pane" data-mode="drawer">
              {tree}
            </div>
          </SheetContent>
        </Sheet>
      )}
    </div>
  );
}

function ViewSwitch({ view }: { view: WorkspaceView }) {
  switch (view) {
    case "overview":
      return <OverviewView />;
    case "files":
      return <FilesView />;
    case "treemap":
      return <TreemapView />;
    case "extensions":
      return <ExtensionsView />;
    case "age":
      return <AgeView />;
    case "owners":
      return <OwnersView />;
    case "errors":
      return <ErrorsView />;
  }
}
