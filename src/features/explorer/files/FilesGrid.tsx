import {
  useTable,
  type ColumnVisibilityState,
  type RowSelectionState,
  type SortingState,
} from "@tanstack/react-table";
import { useVirtualizer } from "@tanstack/react-virtual";
import { ArrowDown, ArrowUp, ChevronsUpDown } from "lucide-react";
import { useCallback, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from "react";

import { formatCount } from "@/lib/formatting/number";
import type { NodeEntry, SortSpec } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import {
  SORT_KEY_BY_COLUMN,
  filesColumns,
  filesTableFeatures,
  type FilesColumnId,
} from "./columns";

export type Density = "compact" | "comfortable";

const ROW_HEIGHT: Record<Density, number> = { compact: 28, comfortable: 36 };

const EMPTY_ROWS: NodeEntry[] = [];

interface FilesGridProps {
  rows: NodeEntry[] | undefined;
  sort: SortSpec;
  onSortChange: (sort: SortSpec) => void;
  columnVisibility: ColumnVisibilityState;
  onColumnVisibilityChange: (next: ColumnVisibilityState) => void;
  selection: RowSelectionState;
  onSelectionChange: (next: RowSelectionState) => void;
  density: Density;
  /** Enter / double-click on a directory row. */
  onActivate: (entry: NodeEntry) => void;
  loading?: boolean;
  /** Test/inspection hook: how many rows are mounted. */
  className?: string;
}

/**
 * Virtualized data grid over ONE server page (TanStack Table v9 headless model
 * + TanStack Virtual). Sorting is manual (server), selection is keyed by node
 * id, and only the rows near the viewport exist in the DOM.
 */
export function FilesGrid({
  rows,
  sort,
  onSortChange,
  columnVisibility,
  onColumnVisibilityChange,
  selection,
  onSelectionChange,
  density,
  onActivate,
  loading,
  className,
}: FilesGridProps) {
  const data = rows ?? EMPTY_ROWS;
  const sorting = useMemo<SortingState>(() => {
    const columnId = (Object.keys(SORT_KEY_BY_COLUMN) as FilesColumnId[]).find(
      (id) => SORT_KEY_BY_COLUMN[id] === sort.key,
    );
    return columnId ? [{ id: columnId, desc: sort.direction === "desc" }] : [];
  }, [sort]);

  const table = useTable(
    {
      features: filesTableFeatures,
      columns: filesColumns,
      data,
      getRowId: (row) => String(row.node.nodeId),
      manualSorting: true,
      enableSortingRemoval: false,
      enableMultiSort: false,
      state: { sorting, columnVisibility, rowSelection: selection },
      onSortingChange: (updater) => {
        const next = typeof updater === "function" ? updater(sorting) : updater;
        const first = next[0];
        if (!first) return;
        const key = SORT_KEY_BY_COLUMN[first.id as FilesColumnId];
        if (key) onSortChange({ key, direction: first.desc ? "desc" : "asc" });
      },
      onColumnVisibilityChange: (updater) =>
        onColumnVisibilityChange(
          typeof updater === "function" ? updater(columnVisibility) : updater,
        ),
      onRowSelectionChange: (updater) =>
        onSelectionChange(typeof updater === "function" ? updater(selection) : updater),
    },
    (state) => ({
      sorting: state.sorting,
      columnVisibility: state.columnVisibility,
      rowSelection: state.rowSelection,
    }),
  );

  const tableRows = table.getRowModel().rows;
  const scrollRef = useRef<HTMLDivElement>(null);
  const rowHeight = ROW_HEIGHT[density];
  // eslint-disable-next-line react-hooks/incompatible-library -- virtualizer instance is intentionally not memoised
  const virtualizer = useVirtualizer({
    count: tableRows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => rowHeight,
    overscan: 8,
    getItemKey: (index) => tableRows[index]?.id ?? index,
  });

  // ---- keyboard model: roving focus row, Space toggles, Shift extends, Ctrl+A page ----
  const [focusIndex, setFocusIndex] = useState(0);
  const anchorRef = useRef<number | null>(null);
  const clampedFocus = Math.min(focusIndex, Math.max(0, tableRows.length - 1));

  const focusRow = useCallback(
    (index: number) => {
      const next = Math.max(0, Math.min(tableRows.length - 1, index));
      setFocusIndex(next);
      virtualizer.scrollToIndex(next, { align: "auto" });
      // The row may not be mounted yet; focus after the virtualizer renders it.
      requestAnimationFrame(() => {
        scrollRef.current
          ?.querySelector<HTMLElement>(`[role="row"][data-index="${next}"]`)
          ?.focus();
      });
    },
    [tableRows.length, virtualizer],
  );

  const selectRange = useCallback(
    (from: number, to: number, additive: boolean) => {
      const [a, b] = from <= to ? [from, to] : [to, from];
      const next: RowSelectionState = additive ? { ...selection } : {};
      for (let i = a; i <= b; i++) {
        const row = tableRows[i];
        if (row) next[row.id] = true;
      }
      onSelectionChange(next);
    },
    [selection, tableRows, onSelectionChange],
  );

  const onRowClick = (event: MouseEvent, index: number) => {
    const row = tableRows[index];
    if (!row) return;
    setFocusIndex(index);
    if (event.shiftKey && anchorRef.current !== null) {
      selectRange(anchorRef.current, index, event.ctrlKey || event.metaKey);
      return;
    }
    anchorRef.current = index;
    if (event.ctrlKey || event.metaKey) {
      row.toggleSelected();
    } else {
      onSelectionChange({ [row.id]: true });
    }
  };

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    const index = clampedFocus;
    const row = tableRows[index];
    switch (event.key) {
      case "ArrowDown":
      case "ArrowUp": {
        event.preventDefault();
        const next = event.key === "ArrowDown" ? index + 1 : index - 1;
        if (next < 0 || next >= tableRows.length) return;
        if (event.shiftKey) {
          if (anchorRef.current === null) anchorRef.current = index;
          selectRange(anchorRef.current, next, false);
        }
        focusRow(next);
        break;
      }
      case "PageDown":
      case "PageUp": {
        event.preventDefault();
        const visible = Math.max(
          1,
          Math.floor((scrollRef.current?.clientHeight ?? 0) / rowHeight) - 1,
        );
        focusRow(event.key === "PageDown" ? index + visible : index - visible);
        break;
      }
      case "Home": {
        event.preventDefault();
        // Mirrors the Shift+Arrow branch above: extend the existing anchor to
        // the first row of this page rather than replacing the selection, so
        // Shift+Home behaves like every other range-select gesture here.
        if (event.shiftKey) {
          if (anchorRef.current === null) anchorRef.current = index;
          selectRange(anchorRef.current, 0, false);
        }
        focusRow(0);
        break;
      }
      case "End": {
        event.preventDefault();
        if (event.shiftKey) {
          if (anchorRef.current === null) anchorRef.current = index;
          selectRange(anchorRef.current, tableRows.length - 1, false);
        }
        focusRow(tableRows.length - 1);
        break;
      }
      case " ":
        event.preventDefault();
        if (row) {
          anchorRef.current = index;
          row.toggleSelected();
        }
        break;
      case "Enter":
        event.preventDefault();
        if (row) onActivate(row.original);
        break;
      case "a":
      case "A":
        if (event.ctrlKey || event.metaKey) {
          event.preventDefault();
          table.toggleAllRowsSelected(true);
        }
        break;
      case "Escape":
        if (Object.keys(selection).length > 0) {
          event.preventDefault();
          onSelectionChange({});
        }
        break;
      default:
    }
  };

  const visibleColumns = table.getVisibleLeafColumns();
  const gridTemplate = visibleColumns
    .map((col) => {
      const id = col.id as FilesColumnId;
      if (id === "name" || id === "path")
        return `minmax(${col.columnDef.minSize ?? 100}px, ${col.getSize()}fr)`;
      return `${col.getSize()}px`;
    })
    .join(" ");

  const virtualItems = virtualizer.getVirtualItems();
  const selectedCount = Object.keys(selection).length;

  // Voiced select-all (#74). Derived, not set in the Ctrl+A branch: it must
  // go back to "" when the selection empties so the next select-all is a
  // fresh mutation the screen reader reads; the selection bar's own status
  // fires only on mount and its summary is plain text.
  const allSelected = tableRows.length > 0 && tableRows.every((row) => row.getIsSelected());
  const selectAllMessage = !allSelected
    ? ""
    : tableRows.length === 1
      ? "The only row on this page selected."
      : `All ${formatCount(tableRows.length)} rows on this page selected.`;

  return (
    <div
      className={cn(
        "bg-card flex min-h-0 flex-1 flex-col overflow-hidden rounded-lg border",
        className,
      )}
      data-density={density}
    >
      <div
        ref={scrollRef}
        role="grid"
        aria-label="Files"
        aria-rowcount={tableRows.length}
        aria-multiselectable="true"
        aria-busy={loading || undefined}
        className="focus-visible:ring-ring/40 min-h-0 flex-1 overflow-auto outline-none"
        onKeyDown={onKeyDown}
        data-selected-count={selectedCount}
      >
        {/* Sticky header */}
        <div
          role="rowgroup"
          className="bg-card sticky top-0 z-10 border-b"
          style={{ minWidth: "100%", width: "max-content" }}
        >
          {table.getHeaderGroups().map((group) => (
            <div
              key={group.id}
              role="row"
              className="grid items-center"
              style={{ gridTemplateColumns: gridTemplate, height: rowHeight + 4 }}
            >
              {group.headers.map((header) => {
                const canSort = header.column.getCanSort();
                const sorted = header.column.getIsSorted();
                const label = header.isPlaceholder ? null : <table.FlexRender header={header} />;
                const numeric = ["logicalSize", "allocatedSize", "errors"].includes(
                  header.column.id,
                );
                return (
                  <div
                    key={header.id}
                    role="columnheader"
                    aria-sort={
                      sorted === "asc"
                        ? "ascending"
                        : sorted === "desc"
                          ? "descending"
                          : canSort
                            ? "none"
                            : undefined
                    }
                    className={cn(
                      "text-muted-foreground flex h-full min-w-0 items-center px-2 text-[11px] font-medium",
                      numeric && "justify-end",
                    )}
                  >
                    {canSort ? (
                      <button
                        type="button"
                        onClick={header.column.getToggleSortingHandler()}
                        className="hover:text-foreground focus-visible:ring-ring/50 flex min-w-0 items-center gap-1 rounded outline-none focus-visible:ring-[3px]"
                      >
                        <span className="truncate">{label}</span>
                        {sorted === "asc" ? (
                          <ArrowUp aria-hidden="true" className="size-3 shrink-0" />
                        ) : sorted === "desc" ? (
                          <ArrowDown aria-hidden="true" className="size-3 shrink-0" />
                        ) : (
                          <ChevronsUpDown
                            aria-hidden="true"
                            className="size-3 shrink-0 opacity-50"
                          />
                        )}
                      </button>
                    ) : (
                      <span className="truncate">{label}</span>
                    )}
                  </div>
                );
              })}
            </div>
          ))}
        </div>

        {/* Virtualized body */}
        <div
          role="rowgroup"
          style={{
            height: virtualizer.getTotalSize(),
            position: "relative",
            minWidth: "100%",
            width: "max-content",
          }}
        >
          {virtualItems.map((item) => {
            const row = tableRows[item.index]!;
            const selected = row.getIsSelected();
            const focused = item.index === clampedFocus;
            return (
              <div
                key={row.id}
                role="row"
                data-index={item.index}
                aria-rowindex={item.index + 1}
                aria-selected={selected}
                tabIndex={focused ? 0 : -1}
                onClick={(e) => onRowClick(e, item.index)}
                onDoubleClick={() => onActivate(row.original)}
                onFocus={() => setFocusIndex(item.index)}
                className={cn(
                  "grid cursor-default items-center border-b text-xs outline-none",
                  "focus-visible:ring-ring/50 focus-visible:ring-[3px] focus-visible:ring-inset",
                  selected ? "bg-primary/10" : "hover:bg-accent/50",
                )}
                style={{
                  gridTemplateColumns: gridTemplate,
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  height: rowHeight,
                  transform: `translateY(${item.start}px)`,
                }}
              >
                {row.getVisibleCells().map((cell) => (
                  <div key={cell.id} role="gridcell" className="min-w-0 px-2">
                    <table.FlexRender cell={cell} />
                  </div>
                ))}
              </div>
            );
          })}
        </div>
      </div>
      <div role="status" aria-live="polite" aria-label="Files selection" className="sr-only">
        {selectAllMessage}
      </div>
    </div>
  );
}
