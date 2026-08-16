import { ArrowRight } from "lucide-react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { toAppError } from "@/lib/tauri";

import { LIMITS, useLargestFiles } from "../hooks";
import { entrySize, formatSize, sizeValue } from "../size";
import { useWorkspace } from "../workspace-context";
import { AgeView } from "./AgeView";
import { BarList } from "./BarList";
import { ExtensionsView } from "./ExtensionsView";
import { OwnersView } from "./OwnersView";
import { SummaryCards } from "./SummaryCards";
import { TreemapView } from "./TreemapView";

/**
 * Scope overview (UX_SPEC §6 main overview): summary cards, treemap, top
 * files and previews of the analytic views. Every panel is its own bounded
 * request; previews reuse the full views in `compact` mode.
 */
export function OverviewView() {
  const { setView } = useWorkspace();
  return (
    <div className="flex flex-col gap-4">
      <SummaryCards />
      <div className="grid gap-4 xl:grid-cols-[minmax(0,3fr)_minmax(0,2fr)]">
        <Card className="min-h-[24rem]">
          <CardHeader className="flex flex-row items-center justify-between space-y-0">
            <CardTitle>Treemap</CardTitle>
            <Button variant="ghost" size="sm" onClick={() => setView("treemap")}>
              Open <ArrowRight aria-hidden="true" />
            </Button>
          </CardHeader>
          <CardContent className="h-[22rem]">
            <TreemapView />
          </CardContent>
        </Card>
        <Card>
          <CardHeader>
            <CardTitle>Largest files</CardTitle>
          </CardHeader>
          <CardContent>
            <LargestFiles />
          </CardContent>
        </Card>
      </div>
      <div className="grid gap-4 lg:grid-cols-3">
        <PreviewCard title="Extensions" onOpen={() => setView("extensions")}>
          <ExtensionsView compact limit={LIMITS.overviewPreview} />
        </PreviewCard>
        <PreviewCard title="Age" onOpen={() => setView("age")}>
          <AgeView compact />
        </PreviewCard>
        <PreviewCard title="Owners" onOpen={() => setView("owners")}>
          <OwnersView compact />
        </PreviewCard>
      </div>
    </div>
  );
}

function PreviewCard({
  title,
  onOpen,
  children,
}: {
  title: string;
  onOpen: () => void;
  children: React.ReactNode;
}) {
  return (
    <Card>
      <CardHeader className="flex flex-row items-center justify-between space-y-0">
        <CardTitle>{title}</CardTitle>
        <Button variant="ghost" size="sm" onClick={onOpen}>
          Open <ArrowRight aria-hidden="true" />
        </Button>
      </CardHeader>
      <CardContent>{children}</CardContent>
    </Card>
  );
}

function LargestFiles() {
  const { scan, state, drillToFiles } = useWorkspace();
  const largest = useLargestFiles(scan.scanId, state.scopeId, LIMITS.largestFiles);
  if (largest.isPending) {
    return (
      <div className="flex flex-col gap-1.5" aria-busy="true">
        {Array.from({ length: 8 }, (_, i) => (
          <Skeleton key={i} className="h-7" />
        ))}
      </div>
    );
  }
  if (largest.isError) {
    return (
      <ErrorState
        compact
        error={toAppError(largest.error)}
        title="Largest files unavailable"
        onRetry={() => void largest.refetch()}
      />
    );
  }
  const items = largest.data.items;
  if (items.length === 0)
    return <p className="text-muted-foreground text-xs">No files in this scope yet.</p>;
  return (
    <BarList
      ariaLabel="Largest files"
      dense
      items={items.map((entry) => {
        const size = entrySize(entry, state.sizeMode);
        return {
          key: String(entry.node.nodeId),
          label: (
            <span className="flex min-w-0 flex-col leading-tight">
              <span className="truncate">{entry.node.name}</span>
              <span className="text-muted-foreground truncate font-mono text-[10px]">
                {entry.node.displayPath}
              </span>
            </span>
          ),
          name: `${entry.node.name}: ${formatSize(size)}`,
          value: sizeValue(size),
          valueLabel: formatSize(size),
          detail:
            state.sizeMode === "logical"
              ? entry.node.allocatedSize === null
                ? "alloc n/a"
                : `alloc ${formatBytes(entry.node.allocatedSize)}`
              : `logical ${formatBytes(entry.node.logicalSize)}`,
          color: "var(--chart-2)",
          onSelect: () => drillToFiles({ nameContains: entry.node.name }, entry.node.parentId),
        };
      })}
    />
  );
}
