import {
  AlertTriangle,
  ChevronDown,
  ChevronRight,
  File,
  Folder,
  FolderOpen,
  Link2,
  Loader2,
  Search,
} from "lucide-react";
import { useCallback, useMemo, useState, type KeyboardEvent } from "react";

import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { formatCount } from "@/lib/formatting/number";
import type { NodeEntry, SortSpec } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { LIMITS, useChildPages, useChildren, useNodeAncestry } from "../hooks";
import { entrySize, formatSize, sizeValue } from "../size";
import { useWorkspace } from "../workspace-context";
import type { SizeMode } from "../workspace-state";

/**
 * Lazy folder tree (UX_SPEC §6 left pane). Every level is one bounded
 * `list_children` page (`LIMITS.treePage`); "Show more" adds one more page up
 * to `LIMITS.treeMaxLoaded`, after which the grid takes over. Nothing here ever
 * asks for a whole subtree.
 */
export function DirectoryTree({ className }: { className?: string }) {
  const { scan, state, setScope, drillToFiles } = useWorkspace();
  const sort = useMemo<SortSpec>(
    () => ({
      key: state.sizeMode === "allocated" ? "allocatedSize" : "logicalSize",
      direction: "desc",
    }),
    [state.sizeMode],
  );
  const root = useChildren(scan.scanId, null, sort, { offset: 0, limit: 1 });
  const ancestry = useNodeAncestry(scan.scanId, state.scopeId);
  // Ancestors of the current scope are open unless the user collapsed them;
  // derived (not synced in an effect) so route restoration expands the path.
  const [opened, setOpened] = useState<ReadonlySet<number>>(() => new Set([1]));
  const [closed, setClosed] = useState<ReadonlySet<number>>(() => new Set());
  const expanded = useMemo(() => {
    const next = new Set(opened);
    for (const entry of ancestry.data ?? []) {
      if (entry.node.nodeId !== state.scopeId) next.add(entry.node.nodeId);
    }
    for (const id of closed) next.delete(id);
    return next;
  }, [opened, closed, ancestry.data, state.scopeId]);
  const [search, setSearch] = useState("");

  const toggle = useCallback(
    (id: number, open?: boolean) => {
      const shouldOpen = open ?? !expanded.has(id);
      setOpened((prev) => {
        const next = new Set(prev);
        if (shouldOpen) next.add(id);
        else next.delete(id);
        return next;
      });
      setClosed((prev) => {
        const next = new Set(prev);
        if (shouldOpen) next.delete(id);
        else next.add(id);
        return next;
      });
    },
    [expanded],
  );

  // Keyboard navigation over the visible tree items (roving focus).
  const onKeyDown = (event: KeyboardEvent<HTMLUListElement>) => {
    const items = Array.from(
      event.currentTarget.querySelectorAll<HTMLElement>('[role="treeitem"]'),
    );
    const current = document.activeElement as HTMLElement | null;
    const index = items.findIndex((el) => el === current);
    if (index === -1) return;
    const item = items[index]!;
    const id = Number(item.dataset.nodeId);
    const isBranch = item.getAttribute("aria-expanded") !== null;
    const isOpen = item.getAttribute("aria-expanded") === "true";
    const focusAt = (i: number) => items[Math.max(0, Math.min(items.length - 1, i))]?.focus();
    switch (event.key) {
      case "ArrowDown":
        event.preventDefault();
        focusAt(index + 1);
        break;
      case "ArrowUp":
        event.preventDefault();
        focusAt(index - 1);
        break;
      case "Home":
        event.preventDefault();
        focusAt(0);
        break;
      case "End":
        event.preventDefault();
        focusAt(items.length - 1);
        break;
      case "ArrowRight":
        event.preventDefault();
        if (isBranch && !isOpen) toggle(id, true);
        else if (isBranch) focusAt(index + 1);
        break;
      case "ArrowLeft": {
        event.preventDefault();
        if (isBranch && isOpen) {
          toggle(id, false);
        } else {
          const parentId = Number(item.dataset.parentId);
          const parent = items.find((el) => Number(el.dataset.nodeId) === parentId);
          parent?.focus();
        }
        break;
      }
      case "Enter":
      case " ":
        event.preventDefault();
        item.click();
        break;
      default:
    }
  };

  const submitSearch = () => {
    const q = search.trim();
    if (q) drillToFiles({ nameContains: q });
  };

  return (
    <div className={cn("flex h-full min-h-0 flex-col", className)}>
      <form
        className="flex shrink-0 items-center gap-1 border-b p-2"
        onSubmit={(e) => {
          e.preventDefault();
          submitSearch();
        }}
      >
        <div className="relative min-w-0 flex-1">
          <Search
            aria-hidden="true"
            className="text-muted-foreground pointer-events-none absolute top-1/2 left-2 size-3.5 -translate-y-1/2"
          />
          <Input
            aria-label="Search names in current scope"
            placeholder="Search names…"
            className="h-8 pl-7 text-xs"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
        </div>
      </form>
      <div className="min-h-0 flex-1 overflow-auto p-1">
        {root.isPending && (
          <div className="flex flex-col gap-1.5 p-2" aria-busy="true">
            <Skeleton className="h-5 w-3/4" />
            <Skeleton className="h-5 w-2/3" />
            <Skeleton className="h-5 w-1/2" />
          </div>
        )}
        {root.isError && (
          <p role="alert" className="text-destructive p-2 text-xs">
            {toAppError(root.error).message}
          </p>
        )}
        {root.data && root.data.items.length === 0 && (
          <p className="text-muted-foreground p-2 text-xs">Nothing has been recorded yet.</p>
        )}
        {root.data && root.data.items.length > 0 && (
          <ul role="tree" aria-label="Folder tree" className="text-xs" onKeyDown={onKeyDown}>
            {root.data.items.map((entry) => (
              <TreeNode
                key={entry.node.nodeId}
                entry={entry}
                level={1}
                parentId={null}
                parentBytes={sizeValue(entrySize(entry, state.sizeMode))}
                expanded={expanded}
                toggle={toggle}
                sort={sort}
                sizeMode={state.sizeMode}
                scopeId={state.scopeId}
                onSelect={setScope}
                onOpenFile={(e) => drillToFiles({ nameContains: e.node.name }, e.node.parentId)}
                partial={root.data.partial}
                isRoot
              />
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

interface TreeNodeProps {
  entry: NodeEntry;
  level: number;
  parentId: number | null;
  parentBytes: number;
  expanded: ReadonlySet<number>;
  toggle: (id: number, open?: boolean) => void;
  sort: SortSpec;
  sizeMode: SizeMode;
  scopeId: number | null;
  onSelect: (id: number | null) => void;
  onOpenFile: (entry: NodeEntry) => void;
  partial: boolean;
  isRoot?: boolean;
}

function TreeNode({
  entry,
  level,
  parentId,
  parentBytes,
  expanded,
  toggle,
  sort,
  sizeMode,
  scopeId,
  onSelect,
  onOpenFile,
  partial,
  isRoot = false,
}: TreeNodeProps) {
  const { node } = entry;
  const id = node.nodeId;
  const isBranch = node.objectType !== "file";
  const isOpen = isBranch && expanded.has(id);
  const selected = isRoot ? scopeId === null || scopeId === 1 : scopeId === id;
  const size = entrySize(entry, sizeMode);
  const bytes = sizeValue(size);
  const fraction = parentBytes > 0 ? Math.min(1, bytes / parentBytes) : 0;
  const errors = entry.errorCount;
  const isReparse = node.objectType === "reparsePoint";

  const label = isRoot ? node.displayPath : node.name;

  return (
    <li role="none">
      <div
        role="treeitem"
        tabIndex={selected ? 0 : -1}
        data-node-id={id}
        data-parent-id={parentId ?? ""}
        aria-level={level}
        aria-expanded={isBranch ? isOpen : undefined}
        aria-selected={selected}
        aria-label={`${label}, ${size.pending ? "size pending" : formatSize(size)}${errors > 0 ? `, ${formatCount(errors)} errors` : ""}`}
        title={node.displayPath}
        onClick={() => (isBranch ? onSelect(isRoot ? null : id) : onOpenFile(entry))}
        className={cn(
          "group focus-visible:ring-ring/50 relative flex h-7 min-w-0 cursor-default items-center gap-1 rounded-md pr-2 outline-none select-none focus-visible:ring-[3px]",
          selected ? "bg-secondary text-secondary-foreground" : "hover:bg-accent/60",
        )}
        style={{ paddingLeft: `${(level - 1) * 14 + 4}px` }}
      >
        <button
          type="button"
          tabIndex={-1}
          aria-hidden="true"
          className={cn(
            "text-muted-foreground hover:text-foreground flex size-5 shrink-0 items-center justify-center rounded",
            !isBranch && "invisible",
          )}
          onClick={(e) => {
            e.stopPropagation();
            toggle(id);
          }}
        >
          {isOpen ? <ChevronDown className="size-3.5" /> : <ChevronRight className="size-3.5" />}
        </button>
        {isReparse ? (
          <Link2 aria-hidden="true" className="text-info size-3.5 shrink-0" />
        ) : isBranch ? (
          isOpen ? (
            <FolderOpen aria-hidden="true" className="text-chart-3 size-3.5 shrink-0" />
          ) : (
            <Folder aria-hidden="true" className="text-chart-3 size-3.5 shrink-0" />
          )
        ) : (
          <File aria-hidden="true" className="text-muted-foreground size-3.5 shrink-0" />
        )}
        <span className="min-w-0 flex-1 truncate">{label}</span>
        {errors > 0 && (
          <span
            className="text-warning-foreground dark:text-warning flex shrink-0 items-center gap-0.5 text-[10px] tabular-nums"
            title={`${formatCount(errors)} scan errors in this folder`}
          >
            <AlertTriangle aria-hidden="true" className="size-3" />
            {errors > 999 ? "999+" : errors}
          </span>
        )}
        <span
          className={cn(
            "text-muted-foreground w-[4.6rem] shrink-0 text-right tabular-nums",
            size.value === null && "italic",
          )}
        >
          {size.pending ? "…" : size.value === null ? "n/a" : formatSize(size, 1)}
        </span>
        {/* Size bar relative to the parent. */}
        <span
          aria-hidden="true"
          className="bg-primary/25 pointer-events-none absolute right-2 bottom-0 h-0.5 rounded"
          style={{ width: `calc((100% - ${(level - 1) * 14 + 30}px) * ${fraction})` }}
        />
      </div>
      {isBranch && isOpen && (
        <TreeChildren
          // Sort changes remount the level so page count resets (bounded rows).
          key={sort.key}
          parent={entry}
          level={level + 1}
          expanded={expanded}
          toggle={toggle}
          sort={sort}
          sizeMode={sizeMode}
          scopeId={scopeId}
          onSelect={onSelect}
          onOpenFile={onOpenFile}
          partial={partial}
        />
      )}
    </li>
  );
}

interface TreeChildrenProps {
  parent: NodeEntry;
  level: number;
  expanded: ReadonlySet<number>;
  toggle: (id: number, open?: boolean) => void;
  sort: SortSpec;
  sizeMode: SizeMode;
  scopeId: number | null;
  onSelect: (id: number | null) => void;
  onOpenFile: (entry: NodeEntry) => void;
  partial: boolean;
}

function TreeChildren({ parent, level, partial, ...rest }: TreeChildrenProps) {
  const { scan, drillToFiles } = useWorkspace();
  const parentId = parent.node.nodeId;
  const [pageCount, setPageCount] = useState(1);
  const pages = useChildPages(scan.scanId, parentId, rest.sort, pageCount, LIMITS.treePage, true);
  const first = pages[0];
  const total = first?.data?.total ?? null;
  const loadedRows = pages.reduce((n, p) => n + (p.data?.items.length ?? 0), 0);
  const maxPages = Math.ceil(LIMITS.treeMaxLoaded / LIMITS.treePage);
  const canLoadMore =
    total !== null && loadedRows < total && pageCount < maxPages && !pages.some((p) => p.isPending);
  const overflow = total !== null && total > LIMITS.treeMaxLoaded && pageCount >= maxPages;
  const parentBytes = sizeValue(entrySize(parent, rest.sizeMode));

  if (first?.isPending) {
    return (
      <ul role="group" className="py-0.5" style={{ paddingLeft: `${(level - 1) * 14 + 8}px` }}>
        <li
          className="text-muted-foreground flex h-6 items-center gap-1 text-[11px]"
          aria-busy="true"
        >
          <Loader2 aria-hidden="true" className="size-3 animate-spin" /> Loading…
        </li>
      </ul>
    );
  }
  if (first?.isError) {
    return (
      <ul role="group" style={{ paddingLeft: `${(level - 1) * 14 + 8}px` }}>
        <li role="alert" className="text-destructive h-6 truncate text-[11px] leading-6">
          {toAppError(first.error).message}
        </li>
      </ul>
    );
  }
  const items = pages.flatMap((p) => p.data?.items ?? []);
  if (items.length === 0) {
    return (
      <ul role="group" style={{ paddingLeft: `${(level - 1) * 14 + 8}px` }}>
        <li className="text-muted-foreground h-6 text-[11px] leading-6 italic">
          {partial ? "Not enumerated yet" : "Empty"}
        </li>
      </ul>
    );
  }
  return (
    <ul role="group">
      {items.map((entry) => (
        <TreeNode
          key={entry.node.nodeId}
          entry={entry}
          level={level}
          parentId={parentId}
          parentBytes={parentBytes}
          partial={partial}
          {...rest}
        />
      ))}
      {(canLoadMore || overflow) && (
        <li role="none" style={{ paddingLeft: `${(level - 1) * 14 + 24}px` }}>
          {canLoadMore ? (
            <Button
              variant="link"
              size="sm"
              className="h-6 px-1 text-[11px]"
              onClick={() => setPageCount((n) => n + 1)}
            >
              Show more ({formatCount((total ?? 0) - loadedRows)} remaining)
            </Button>
          ) : (
            <Button
              variant="link"
              size="sm"
              className="h-6 px-1 text-[11px]"
              onClick={() => drillToFiles({}, parentId)}
              title="The tree shows the largest 1,000 entries; the Files view pages through everything."
            >
              Browse all {formatCount(total ?? 0)} in Files
            </Button>
          )}
        </li>
      )}
    </ul>
  );
}
