import type { ColumnVisibilityState, RowSelectionState } from "@tanstack/react-table";
import { ChevronLeft, ChevronRight, Columns3, Rows3, X } from "lucide-react";
import { useMemo, useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { NativeSelect } from "@/components/ui/native-select";
import { BREAKPOINTS, useMediaQuery } from "@/hooks/use-media-query";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
import type { NodeEntry, PageRequest } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { SelectionOperations } from "@/features/operations";

import {
  COLUMN_LABELS,
  DEFAULT_COLUMN_VISIBILITY,
  NARROW_HIDDEN_COLUMNS,
  filesColumns,
  type FilesColumnId,
} from "../files/columns";
import { FilesFilterBar } from "../files/FilesFilterBar";
import { FilesGrid, type Density } from "../files/FilesGrid";
import { LIMITS, useSearch } from "../hooks";
import { useLocalPref } from "../prefs";
import { useWorkspace } from "../workspace-context";
import { toNodeFilter } from "../workspace-state";

const COLUMNS_KEY = "omnispace.files.columns.v1";
const DENSITY_KEY = "omnispace.files.density.v1";
const PAGE_SIZE_KEY = "omnispace.files.pageSize.v1";

const isVisibilityState = (v: unknown): v is ColumnVisibilityState =>
  typeof v === "object" && v !== null && Object.values(v).every((x) => typeof x === "boolean");
const isDensity = (v: unknown): v is Density => v === "compact" || v === "comfortable";
const isPageSize = (v: unknown): v is (typeof LIMITS.filesPageSizes)[number] =>
  typeof v === "number" && (LIMITS.filesPageSizes as readonly number[]).includes(v);

/**
 * Files grid (UX_SPEC §7): one `search_nodes` page at a time (offset paging,
 * server sort/filter), virtualized rows, keyboard selection, column chooser
 * and density. Totals are requested once per filter (page 0) and reused.
 */
export function FilesView() {
  const { scan, state, nowMs, update, setFilter, setScope } = useWorkspace();
  const [pageSize, setPageSize] = useLocalPref(
    PAGE_SIZE_KEY,
    LIMITS.filesDefaultPageSize,
    isPageSize,
  );
  const [columnVisibility, setColumnVisibility] = useLocalPref<ColumnVisibilityState>(
    COLUMNS_KEY,
    DEFAULT_COLUMN_VISIBILITY,
    isVisibilityState,
  );
  const [density, setDensity] = useLocalPref<Density>(DENSITY_KEY, "compact", isDensity);
  const isStandard = useMediaQuery(BREAKPOINTS.standard);

  const filter = useMemo(
    () => toNodeFilter(state.filter, state.scopeId, nowMs),
    [state.filter, state.scopeId, nowMs],
  );
  const page: PageRequest = { offset: state.page * pageSize, limit: pageSize };
  const firstPage: PageRequest = { offset: 0, limit: pageSize };
  // Page 0 always carries totals (one COUNT per filter); later pages reuse them.
  // It only polls while it *is* the visible page: a running scan would
  // otherwise re-count the whole filtered set every 4 s behind the user's back.
  const first = useSearch(scan.scanId, filter, state.sort, firstPage, true, true, state.page === 0);
  const rest = useSearch(scan.scanId, filter, state.sort, page, false, state.page > 0);
  const current = state.page === 0 ? first : rest;
  const totals = first.data?.totals;

  // Narrow viewports hide lower-priority columns unless the user explicitly enabled them.
  const effectiveVisibility = useMemo<ColumnVisibilityState>(() => {
    if (isStandard) return columnVisibility;
    const next = { ...columnVisibility };
    for (const id of NARROW_HIDDEN_COLUMNS) if (next[id] === undefined) next[id] = false;
    return next;
  }, [columnVisibility, isStandard]);

  const rows = current.data?.page.items;
  const matched = totals?.matched ?? null;
  const pageCount = matched === null ? null : Math.max(1, Math.ceil(matched / pageSize));
  const from = matched === 0 ? 0 : state.page * pageSize + 1;
  const to = state.page * pageSize + (rows?.length ?? 0);
  const contextKey = `${state.scopeId ?? "root"}|${JSON.stringify(state.filter)}|${state.sort.key}|${state.sort.direction}`;

  const onActivate = (entry: NodeEntry) => {
    if (entry.node.objectType === "directory") setScope(entry.node.nodeId);
  };

  return (
    <div className="flex h-full min-h-0 flex-col gap-2">
      <FilesFilterBar filter={state.filter} onChange={setFilter} />

      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <p className="text-muted-foreground" aria-live="polite">
          {current.isPending && !rows ? (
            "Loading…"
          ) : matched === null ? (
            `${formatCount(rows?.length ?? 0)} rows`
          ) : (
            <>
              {formatCount(from)}–{formatCount(to)} of {formatCount(matched)} matching
              {totals && (
                <>
                  {" "}
                  · {formatBytes(totals.logicalBytes)} logical
                  {totals.allocatedUnknownCount === 0
                    ? ` · ${formatBytes(totals.allocatedBytesKnown)} allocated`
                    : ` · allocated unknown for ${formatCount(totals.allocatedUnknownCount)}`}
                </>
              )}
              {current.data?.page.partial && " · scan still running"}
            </>
          )}
        </p>
        <div className="flex items-center gap-1">
          <ColumnChooser visibility={columnVisibility} onChange={setColumnVisibility} />
          <Button
            variant="ghost"
            size="sm"
            className="h-8"
            aria-pressed={density === "comfortable"}
            onClick={() => setDensity(density === "compact" ? "comfortable" : "compact")}
            title="Toggle row density"
          >
            <Rows3 aria-hidden="true" />
            <span className="hidden lg:inline">
              {density === "compact" ? "Compact" : "Comfortable"}
            </span>
          </Button>
        </div>
      </div>

      {current.isError ? (
        <ErrorState
          error={toAppError(current.error)}
          title="Could not load files"
          onRetry={() => void current.refetch()}
        />
      ) : rows && rows.length === 0 && !current.isPending ? (
        <EmptyState
          title="No matching files"
          description={
            current.data?.page.partial
              ? "The scan is still running; results appear as folders are committed."
              : "Try widening the filters or choosing a different scope."
          }
          className="flex-1"
        />
      ) : (
        <FilesSection
          key={contextKey}
          rows={rows}
          loading={current.isPending || current.isPlaceholderData}
          columnVisibility={effectiveVisibility}
          onColumnVisibilityChange={setColumnVisibility}
          density={density}
          onActivate={onActivate}
        />
      )}

      <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
        <label className="flex items-center gap-2">
          <span className="text-muted-foreground">Rows per page</span>
          <NativeSelect
            aria-label="Rows per page"
            className="h-8 w-[5.5rem] text-xs"
            value={pageSize}
            onChange={(e) => {
              const next = Number(e.target.value);
              if (isPageSize(next)) {
                setPageSize(next);
                update({ page: 0 });
              }
            }}
          >
            {LIMITS.filesPageSizes.map((n) => (
              <option key={n} value={n}>
                {n}
              </option>
            ))}
          </NativeSelect>
        </label>
        <div className="flex items-center gap-1">
          <Button
            variant="outline"
            size="sm"
            className="h-8"
            disabled={state.page === 0}
            onClick={() => update({ page: Math.max(0, state.page - 1) })}
            aria-label="Previous page"
          >
            <ChevronLeft aria-hidden="true" /> Prev
          </Button>
          <span
            className="text-muted-foreground min-w-[7rem] text-center tabular-nums"
            aria-live="polite"
          >
            Page {formatCount(state.page + 1)}
            {pageCount !== null && ` of ${formatCount(pageCount)}`}
          </span>
          <Button
            variant="outline"
            size="sm"
            className="h-8"
            disabled={
              pageCount !== null ? state.page + 1 >= pageCount : (rows?.length ?? 0) < pageSize
            }
            onClick={() => update({ page: state.page + 1 })}
            aria-label="Next page"
          >
            Next <ChevronRight aria-hidden="true" />
          </Button>
        </div>
      </div>
    </div>
  );
}

interface FilesSectionProps {
  rows: NodeEntry[] | undefined;
  loading: boolean;
  columnVisibility: ColumnVisibilityState;
  onColumnVisibilityChange: (next: ColumnVisibilityState) => void;
  density: Density;
  onActivate: (entry: NodeEntry) => void;
}

/** Owns selection so it resets whenever scope/filter/sort change (keyed by parent). */
function FilesSection({
  rows,
  loading,
  columnVisibility,
  onColumnVisibilityChange,
  density,
  onActivate,
}: FilesSectionProps) {
  const { scan, state, update } = useWorkspace();
  const [selection, setSelection] = useState<RowSelectionState>({});
  const selectedIds = Object.keys(selection);
  const selectedRows = useMemo(
    () => (rows ?? []).filter((r) => selection[String(r.node.nodeId)]),
    [rows, selection],
  );
  const selectedItems = useMemo(
    () => selectedRows.map((r) => ({ scanId: scan.scanId, nodeId: r.node.nodeId })),
    [selectedRows, scan.scanId],
  );
  const selectedBytes = selectedRows.reduce(
    (a, r) => a + (r.stats ? r.stats.logicalBytes : r.node.logicalSize),
    0,
  );

  return (
    <>
      {selectedIds.length > 0 && (
        <div
          role="status"
          className="bg-secondary text-secondary-foreground flex flex-wrap items-center gap-2 rounded-md px-3 py-1.5 text-xs"
        >
          <span className="font-medium">
            {formatCount(selectedIds.length)} selected
            {selectedRows.length > 0 && ` · ${formatBytes(selectedBytes)} logical`}
          </span>
          <Button
            variant="ghost"
            size="sm"
            className="ml-auto h-7"
            onClick={() => setSelection({})}
          >
            <X aria-hidden="true" /> Clear
          </Button>
          <div className="basis-full" />
          <SelectionOperations
            items={selectedItems}
            initiatedBy="Scan workspace selection"
            contextPath={selectedRows[0]?.node.displayPath}
            onCompleted={() => setSelection({})}
            disabledReason={
              scan.source === "imported"
                ? "it's an offline snapshot — its paths must be revalidated against this machine's live filesystem before anything can be moved, copied or deleted. Rescan this location to do that."
                : undefined
            }
          />
        </div>
      )}
      <FilesGrid
        rows={rows}
        sort={state.sort}
        onSortChange={(sort) => update({ sort, page: 0 })}
        columnVisibility={columnVisibility}
        onColumnVisibilityChange={onColumnVisibilityChange}
        selection={selection}
        onSelectionChange={setSelection}
        density={density}
        onActivate={onActivate}
        loading={loading}
        className={cn(loading && "opacity-80")}
      />
    </>
  );
}

function ColumnChooser({
  visibility,
  onChange,
}: {
  visibility: ColumnVisibilityState;
  onChange: (next: ColumnVisibilityState) => void;
}) {
  const hideable = filesColumns.filter((c) => c.enableHiding !== false && c.id);
  return (
    <details className="relative">
      <summary
        className="hover:bg-accent flex h-8 cursor-pointer list-none items-center gap-1.5 rounded-md px-2.5 text-xs font-medium select-none"
        aria-label="Choose columns"
      >
        <Columns3 aria-hidden="true" className="size-4" />
        <span className="hidden lg:inline">Columns</span>
      </summary>
      <div className="bg-popover text-popover-foreground absolute right-0 z-20 mt-1 w-52 rounded-md border p-2 shadow-md">
        <ul className="flex flex-col gap-1">
          {hideable.map((col) => {
            const id = col.id as FilesColumnId;
            const checked = visibility[id] !== false;
            return (
              <li key={id}>
                <label className="flex items-center gap-2 text-xs">
                  <Checkbox
                    checked={checked}
                    onCheckedChange={(v) => onChange({ ...visibility, [id]: v === true })}
                    aria-label={`Show column ${COLUMN_LABELS[id]}`}
                  />
                  {COLUMN_LABELS[id]}
                </label>
              </li>
            );
          })}
        </ul>
        <Button
          variant="ghost"
          size="sm"
          className="mt-2 h-7 w-full"
          onClick={() => onChange(DEFAULT_COLUMN_VISIBILITY)}
        >
          Reset to defaults
        </Button>
      </div>
    </details>
  );
}
