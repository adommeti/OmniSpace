import { useQueries } from "@tanstack/react-query";
import { keepPreviousData } from "@tanstack/react-query";
import { useMemo, useRef, useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Skeleton } from "@/components/ui/skeleton";
import { useElementSize } from "@/hooks/use-element-size";
import { useBackend } from "@/lib/backend";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import type { NodeEntry, PageRequest, SortSpec } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { LIMITS, explorerKeys, useChildren, useScopeSummary } from "../hooks";
import { entrySize, formatSize, sizeValue, summarySize } from "../size";
import { squarify, type Rect } from "../treemap/squarify";
import { useWorkspace } from "../workspace-context";
import type { SizeMode } from "../workspace-state";

type ColorMode = "folder" | "extension";

const PALETTE = [
  "var(--chart-1)",
  "var(--chart-2)",
  "var(--chart-3)",
  "var(--chart-4)",
  "var(--chart-5)",
];
const OTHER_COLOR = "var(--muted-foreground)";
/** Nest one more level inside the largest directory tiles (bounded requests). */
const NESTED_TILES = 6;
const NESTED_CHILD_LIMIT = 12;
const MIN_LABEL_WIDTH = 56;
const MIN_LABEL_HEIGHT = 18;
const MIN_NEST_SIZE = 140;

interface Tile {
  key: string;
  label: string;
  path: string;
  bytes: number;
  logical: number;
  allocated: number | null;
  count?: number;
  entry?: NodeEntry;
  color: string;
  isOther?: boolean;
  isFile?: boolean;
}

function extensionColor(ext: string | null): string {
  if (ext === null) return PALETTE[0]!;
  let h = 0;
  for (let i = 0; i < ext.length; i++) h = (h * 31 + ext.charCodeAt(i)) >>> 0;
  return PALETTE[h % PALETTE.length]!;
}

/**
 * Scoped treemap (UX_SPEC §8): the top `LIMITS.treemapTiles` children of the
 * scope by the selected size mode, one bounded request; anything beyond that
 * plus the parent's own remainder is one "Other" tile. The largest directory
 * tiles nest one more level (≤ `NESTED_TILES` further bounded requests).
 */
export function TreemapView() {
  const { scan, state, setScope, setSizeMode, drillToFiles } = useWorkspace();
  const [colorMode, setColorMode] = useState<ColorMode>("folder");
  const sort = useMemo<SortSpec>(
    () => ({
      key: state.sizeMode === "allocated" ? "allocatedSize" : "logicalSize",
      direction: "desc",
    }),
    [state.sizeMode],
  );
  const rootPage = useChildren(scan.scanId, null, sort, { offset: 0, limit: 1 });
  const rootId = rootPage.data?.items[0]?.node.nodeId ?? null;
  const parentId = state.scopeId ?? rootId;
  const summary = useScopeSummary(scan.scanId, state.scopeId);
  const children = useChildren(
    scan.scanId,
    parentId,
    sort,
    { offset: 0, limit: LIMITS.treemapTiles },
    parentId !== null,
  );

  const containerRef = useRef<HTMLDivElement>(null);
  const size = useElementSize(containerRef, { width: 960, height: 520 });

  const scopeBytes = summary.data ? sizeValue(summarySize(summary.data, state.sizeMode)) : 0;

  // ---- top-level tiles ------------------------------------------------------
  const tiles = useMemo<Tile[]>(() => {
    const items = children.data?.items ?? [];
    const out: Tile[] = items.map((entry, index) => {
      const fig = entrySize(entry, state.sizeMode);
      const isDir = entry.node.objectType !== "file";
      return {
        key: String(entry.node.nodeId),
        label: entry.node.name,
        path: entry.node.displayPath,
        bytes: sizeValue(fig),
        logical: entry.stats ? entry.stats.logicalBytes : entry.node.logicalSize,
        allocated: entry.stats
          ? entry.stats.allocatedUnknownCount > 0 && entry.stats.allocatedBytesKnown === 0
            ? null
            : entry.stats.allocatedBytesKnown
          : entry.node.allocatedSize,
        count: entry.stats?.fileCount,
        entry,
        isFile: !isDir,
        color:
          colorMode === "extension"
            ? isDir
              ? "var(--chart-1)"
              : extensionColor(entry.extension)
            : PALETTE[index % PALETTE.length]!,
      };
    });
    const shown = out.reduce((a, t) => a + t.bytes, 0);
    const remainder = scopeBytes - shown;
    const total = children.data?.total ?? items.length;
    if (remainder > 0 && (total > items.length || remainder > scopeBytes * 0.002)) {
      out.push({
        key: "other",
        label: total > items.length ? `Other (${formatCount(total - items.length)} more)` : "Other",
        path: "",
        bytes: remainder,
        logical: remainder,
        allocated: null,
        color: OTHER_COLOR,
        isOther: true,
      });
    }
    return out;
  }, [children.data, state.sizeMode, colorMode, scopeBytes]);

  const layout = useMemo(() => {
    const bounds: Rect = { x: 0, y: 0, width: size.width, height: size.height };
    return squarify(tiles, (t) => t.bytes, bounds, 1.5);
  }, [tiles, size.width, size.height]);

  // ---- nested level for the biggest directory tiles ---------------------------
  const nestedTargets = useMemo(
    () =>
      layout
        .filter(
          (l) =>
            l.item.entry &&
            !l.item.isFile &&
            l.rect.width >= MIN_NEST_SIZE &&
            l.rect.height >= MIN_NEST_SIZE,
        )
        .slice(0, NESTED_TILES),
    [layout],
  );
  const backend = useBackend();
  const nestedQueries = useQueries({
    queries: nestedTargets.map((target) => {
      const id = target.item.entry!.node.nodeId;
      const page: PageRequest = { offset: 0, limit: NESTED_CHILD_LIMIT };
      return {
        queryKey: explorerKeys.children(scan.scanId, id, sort, page),
        queryFn: () => backend.listChildren({ scanId: scan.scanId, parentId: id, sort, page }),
        placeholderData: keepPreviousData,
      };
    }),
  });

  if (rootPage.isError || children.isError || summary.isError) {
    const err = rootPage.error ?? children.error ?? summary.error;
    return (
      <ErrorState
        error={toAppError(err)}
        title="Treemap unavailable"
        onRetry={() => {
          void rootPage.refetch();
          void children.refetch();
          void summary.refetch();
        }}
      />
    );
  }

  const loading = rootPage.isPending || children.isPending || summary.isPending;
  const empty = !loading && (tiles.length === 0 || tiles.every((t) => t.bytes <= 0));
  const allocatedUnavailable = state.sizeMode === "allocated" && scopeBytes === 0 && !loading;

  return (
    <div className="flex h-full min-h-0 flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <p className="text-muted-foreground">
          Top {LIMITS.treemapTiles} entries by {state.sizeMode} size; smaller ones are grouped as
          “Other”. Click a folder to drill in.
          {children.data?.partial && " Scan still running — provisional."}
        </p>
        <div
          role="radiogroup"
          aria-label="Colour by"
          className="bg-muted inline-flex h-7 rounded-md p-0.5"
        >
          {(["folder", "extension"] as const).map((mode) => (
            <button
              key={mode}
              type="button"
              role="radio"
              aria-checked={colorMode === mode}
              onClick={() => setColorMode(mode)}
              className={cn(
                "h-6 rounded-[5px] px-2 text-[11px] font-medium",
                colorMode === mode ? "bg-background shadow-xs" : "text-muted-foreground",
              )}
            >
              {mode === "folder" ? "Colour: folder" : "Colour: extension"}
            </button>
          ))}
        </div>
      </div>
      <div
        ref={containerRef}
        className="relative min-h-[320px] flex-1 overflow-hidden rounded-lg border"
      >
        {loading && <Skeleton className="absolute inset-0" />}
        {empty && (
          <EmptyState
            className="absolute inset-4"
            title={allocatedUnavailable ? "Allocated size is unavailable here" : "Nothing to draw"}
            description={
              allocatedUnavailable
                ? "This scan did not collect allocation info (network share or Quick profile). Logical size is never substituted."
                : children.data?.partial
                  ? "Folder sizes appear once enumeration finishes."
                  : "This scope contains no files with a known size."
            }
            action={
              allocatedUnavailable ? (
                <Button size="sm" variant="outline" onClick={() => setSizeMode("logical")}>
                  Show logical size
                </Button>
              ) : undefined
            }
          />
        )}
        {!loading && !empty && (
          // role="img" would make every child presentational per ARIA - the
          // ~40 role="button" tiles inside are real, individually focusable
          // controls, so the container needs a role that doesn't strip them
          // out of the accessibility tree. role="group" keeps the same
          // aria-label as the container's accessible name without claiming
          // the tiles are just decorative pixels.
          <svg
            role="group"
            aria-label={`Treemap of ${state.scopeId === null ? scan.displayName : "current scope"}`}
            width={size.width}
            height={size.height}
            viewBox={`0 0 ${size.width} ${size.height}`}
            className="block"
          >
            {layout.map(({ item, rect }) => {
              const nestedIndex = nestedTargets.findIndex((n) => n.item.key === item.key);
              const nested = nestedIndex === -1 ? undefined : nestedQueries[nestedIndex]?.data;
              const canDrill = !!item.entry && !item.isFile;
              const canOpen = !!item.entry && item.isFile;
              const title = `${item.label}\nLogical ${formatBytes(item.logical)}\nAllocated ${
                item.allocated === null ? "Unavailable" : formatBytes(item.allocated)
              }${item.count !== undefined ? `\n${formatCount(item.count)} files` : ""}`;
              return (
                <g
                  key={item.key}
                  transform={`translate(${rect.x} ${rect.y})`}
                  role={canDrill || canOpen ? "button" : undefined}
                  tabIndex={canDrill || canOpen ? 0 : undefined}
                  aria-label={`${item.label}: ${formatBytes(item.bytes)}`}
                  className={cn(
                    (canDrill || canOpen) &&
                      "cursor-pointer outline-none focus-visible:[&>rect]:stroke-[3]",
                  )}
                  onClick={() => {
                    if (canDrill) setScope(item.entry!.node.nodeId);
                    else if (canOpen)
                      drillToFiles(
                        { nameContains: item.entry!.node.name },
                        item.entry!.node.parentId,
                      );
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      (e.currentTarget as SVGGElement).dispatchEvent(
                        new MouseEvent("click", { bubbles: true }),
                      );
                    }
                  }}
                >
                  <title>{title}</title>
                  <rect
                    width={rect.width}
                    height={rect.height}
                    rx={2}
                    fill={item.color}
                    fillOpacity={item.isOther ? 0.35 : 0.8}
                    stroke="var(--background)"
                    strokeWidth={1}
                  />
                  {nested && nested.items.length > 0 && rect.width > 40 && rect.height > 40 && (
                    <NestedTiles
                      entries={nested.items}
                      parentBytes={item.bytes}
                      bounds={{
                        x: 3,
                        y: rect.height >= 32 ? 32 : MIN_LABEL_HEIGHT + 2,
                        width: rect.width - 6,
                        height: rect.height - (rect.height >= 32 ? 35 : MIN_LABEL_HEIGHT + 5),
                      }}
                      sizeMode={state.sizeMode}
                      color={item.color}
                    />
                  )}
                  {rect.width >= MIN_LABEL_WIDTH && rect.height >= MIN_LABEL_HEIGHT && (
                    <text
                      x={4}
                      y={13}
                      fontSize={11}
                      fill="var(--foreground)"
                      className="pointer-events-none select-none"
                    >
                      <tspan>{truncate(item.label, rect.width - 8)}</tspan>
                      {rect.height >= 32 && (
                        <tspan x={4} dy={13} fillOpacity={0.75} fontSize={10}>
                          {formatBytes(item.bytes)}
                        </tspan>
                      )}
                    </text>
                  )}
                </g>
              );
            })}
          </svg>
        )}
      </div>
      {tiles.length > 0 && (
        <p className="text-muted-foreground text-[11px]" aria-live="polite">
          {formatCount(tiles.filter((t) => !t.isOther).length)} tiles shown for{" "}
          {formatSize(
            summary.data
              ? summarySize(summary.data, state.sizeMode)
              : { value: null, exact: false },
          )}
          {summary.data &&
            state.sizeMode === "allocated" &&
            summary.data.allocatedUnknownCount > 0 && (
              <>
                {" "}
                · allocated size unknown for {formatCount(summary.data.allocatedUnknownCount)} files
                (never substituted)
              </>
            )}
        </p>
      )}
    </div>
  );
}

function truncate(label: string, widthPx: number): string {
  const chars = Math.max(1, Math.floor(widthPx / 6.2));
  return label.length <= chars ? label : `${label.slice(0, Math.max(1, chars - 1))}…`;
}

interface NestedTilesProps {
  entries: NodeEntry[];
  parentBytes: number;
  bounds: Rect;
  sizeMode: SizeMode;
  color: string;
}

function NestedTiles({ entries, parentBytes, bounds, sizeMode, color }: NestedTilesProps) {
  const items = entries.map((entry) => ({ entry, bytes: sizeValue(entrySize(entry, sizeMode)) }));
  const shown = items.reduce((a, i) => a + i.bytes, 0);
  const rest = parentBytes - shown;
  const all = rest > parentBytes * 0.01 ? [...items, { entry: undefined, bytes: rest }] : items;
  const layout = squarify(all, (i) => i.bytes, bounds, 1);
  return (
    <g aria-hidden="true">
      {layout.map(({ item, rect }, index) => (
        <g
          key={item.entry?.node.nodeId ?? `rest-${index}`}
          transform={`translate(${rect.x} ${rect.y})`}
        >
          <rect
            width={rect.width}
            height={rect.height}
            fill={item.entry ? color : "var(--muted)"}
            fillOpacity={item.entry ? 0.55 : 0.5}
            stroke="var(--background)"
            strokeWidth={0.75}
          />
          {item.entry && rect.width >= 48 && rect.height >= 16 && (
            <text
              x={3}
              y={11}
              fontSize={9.5}
              fill="var(--foreground)"
              fillOpacity={0.85}
              className="pointer-events-none select-none"
            >
              {truncate(item.entry.node.name, rect.width - 6)}
            </text>
          )}
        </g>
      ))}
    </g>
  );
}
