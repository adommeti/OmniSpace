import {
  columnSizingFeature,
  columnVisibilityFeature,
  createColumnHelper,
  rowSelectionFeature,
  rowSortingFeature,
  tableFeatures,
  type ColumnVisibilityState,
} from "@tanstack/react-table";
import { AlertTriangle, File, Folder, Link2 } from "lucide-react";

import { Checkbox } from "@/components/ui/checkbox";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatDateTime } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import type { NodeEntry, NodeSortKey } from "@/lib/tauri";
import { cn } from "@/lib/utils";

/** Registered TanStack Table v9 features for the files grid. */
export const filesTableFeatures = tableFeatures({
  rowSelectionFeature,
  rowSortingFeature,
  columnVisibilityFeature,
  columnSizingFeature,
});

const helper = createColumnHelper<typeof filesTableFeatures, NodeEntry>();

export type FilesColumnId =
  | "select"
  | "name"
  | "logicalSize"
  | "allocatedSize"
  | "modifiedAt"
  | "owner"
  | "extension"
  | "path"
  | "createdAt"
  | "attributes"
  | "identity"
  | "errors";

/** Column ⇄ server sort key (`search_nodes` sorts in SQLite; the grid never sorts client-side). */
export const SORT_KEY_BY_COLUMN: Partial<Record<FilesColumnId, NodeSortKey>> = {
  name: "name",
  logicalSize: "logicalSize",
  allocatedSize: "allocatedSize",
  modifiedAt: "modifiedAt",
  createdAt: "createdAt",
  extension: "extension",
  path: "path",
};

export const COLUMN_LABELS: Record<FilesColumnId, string> = {
  select: "Select",
  name: "Name",
  logicalSize: "Logical size",
  allocatedSize: "Allocated",
  modifiedAt: "Modified",
  owner: "Owner",
  extension: "Extension",
  path: "Path",
  createdAt: "Created",
  attributes: "Attributes",
  identity: "Identity / links",
  errors: "Errors",
};

/** UX_SPEC §7 default set; the rest are optional via the column chooser. */
export const DEFAULT_COLUMN_VISIBILITY: ColumnVisibilityState = {
  createdAt: false,
  attributes: false,
  identity: false,
  errors: false,
};

/** Columns dropped first when the viewport is narrow (UX_SPEC §7 priority). */
export const NARROW_HIDDEN_COLUMNS: FilesColumnId[] = ["owner", "extension"];

export function formatAttributes(attributes: number | null): string {
  if (attributes === null) return "—";
  const flags: string[] = [];
  if (attributes & 0x1) flags.push("R");
  if (attributes & 0x2) flags.push("H");
  if (attributes & 0x4) flags.push("S");
  if (attributes & 0x10) flags.push("D");
  if (attributes & 0x20) flags.push("A");
  if (attributes & 0x400) flags.push("L");
  if (attributes & 0x800) flags.push("C");
  if (attributes & 0x200) flags.push("SP");
  if (attributes & 0x2000) flags.push("I");
  if (attributes & 0x4000) flags.push("E");
  return flags.length ? flags.join("") : `0x${attributes.toString(16)}`;
}

function identityLabel(entry: NodeEntry): string {
  const links = entry.node.hardLinkCount;
  const id = entry.node.fileIdentity;
  if (links === null && id === null) return "—";
  const idText = id
    ? id
        .slice(0, 8)
        .map((b) => b.toString(16).padStart(2, "0"))
        .join("")
    : "no id";
  return `${links === null ? "?" : links} link${links === 1 ? "" : "s"} · ${idText}`;
}

export function timestamp(ms: number | null): string {
  return ms === null ? "—" : formatDateTime(new Date(ms).toISOString());
}

/** Column definitions are static (module scope) so TanStack keeps stable models. */
export const filesColumns = helper.columns([
  helper.display({
    id: "select",
    size: 36,
    minSize: 36,
    maxSize: 36,
    enableHiding: false,
    header: ({ table }) => (
      <Checkbox
        aria-label="Select all rows on this page"
        checked={
          table.getIsAllRowsSelected()
            ? true
            : table.getIsSomeRowsSelected()
              ? "indeterminate"
              : false
        }
        onCheckedChange={(v) => table.toggleAllRowsSelected(v === true)}
      />
    ),
    cell: ({ row }) => (
      <Checkbox
        aria-label={`Select ${row.original.node.name}`}
        checked={row.getIsSelected()}
        onCheckedChange={(v) => row.toggleSelected(v === true)}
        onClick={(e) => e.stopPropagation()}
        tabIndex={-1}
      />
    ),
  }),
  helper.accessor((e) => e.node.name, {
    id: "name",
    header: "Name",
    size: 260,
    minSize: 140,
    enableHiding: false,
    cell: ({ row }) => {
      const { node } = row.original;
      const isDir = node.objectType === "directory";
      const isReparse = node.objectType === "reparsePoint";
      return (
        <span className="flex min-w-0 items-center gap-1.5">
          {isReparse ? (
            <Link2 aria-hidden="true" className="text-info size-3.5 shrink-0" />
          ) : isDir ? (
            <Folder aria-hidden="true" className="text-chart-3 size-3.5 shrink-0" />
          ) : (
            <File aria-hidden="true" className="text-muted-foreground size-3.5 shrink-0" />
          )}
          <span className="truncate" title={node.name}>
            {node.name}
          </span>
          {row.original.errorCount > 0 && (
            <AlertTriangle
              aria-label={`${formatCount(row.original.errorCount)} errors`}
              className="text-warning-foreground dark:text-warning size-3 shrink-0"
            />
          )}
        </span>
      );
    },
  }),
  helper.accessor(
    (e) =>
      e.stats
        ? e.stats.logicalBytes
        : e.node.objectType === "directory"
          ? null
          : e.node.logicalSize,
    {
      id: "logicalSize",
      header: "Logical size",
      size: 110,
      minSize: 90,
      cell: ({ getValue }) => {
        const v = getValue();
        return (
          <span
            className={cn(
              "block text-right tabular-nums",
              v === null && "text-muted-foreground italic",
            )}
            title={v === null ? "Folder totals are computed when the scan finishes" : undefined}
          >
            {v === null ? "Pending" : formatBytes(v)}
          </span>
        );
      },
    },
  ),
  helper.accessor(
    (e) => {
      if (e.stats) {
        if (e.stats.allocatedUnknownCount > 0 && e.stats.allocatedBytesKnown === 0) return null;
        return e.stats.allocatedBytesKnown;
      }
      if (e.node.objectType === "directory") return null;
      return e.node.allocatedSize;
    },
    {
      id: "allocatedSize",
      header: "Allocated",
      size: 110,
      minSize: 90,
      cell: ({ getValue, row }) => {
        const v = getValue();
        const partial = row.original.stats ? row.original.stats.allocatedUnknownCount > 0 : false;
        const pending = row.original.node.objectType === "directory" && !row.original.stats;
        return (
          <span
            className={cn(
              "block text-right tabular-nums",
              v === null && "text-muted-foreground italic",
            )}
            title={
              pending
                ? "Folder totals are computed when the scan finishes"
                : v === null
                  ? "Allocated size unavailable"
                  : partial
                    ? "Some files lack allocation info"
                    : undefined
            }
          >
            {pending
              ? "Pending"
              : v === null
                ? "Unavailable"
                : `${partial ? "≥ " : ""}${formatBytes(v)}`}
          </span>
        );
      },
    },
  ),
  helper.accessor((e) => e.node.modifiedAt, {
    id: "modifiedAt",
    header: "Modified",
    size: 150,
    minSize: 120,
    cell: ({ getValue }) => (
      <span className="block truncate tabular-nums">{timestamp(getValue())}</span>
    ),
  }),
  helper.accessor((e) => e.node.ownerSid, {
    id: "owner",
    header: "Owner",
    size: 170,
    minSize: 110,
    enableSorting: false,
    cell: ({ getValue }) => {
      const sid = getValue();
      return (
        <span className="block truncate font-mono text-[11px]" title={sid ?? "Owner not collected"}>
          {sid ?? <span className="text-muted-foreground font-sans italic">not collected</span>}
        </span>
      );
    },
  }),
  helper.accessor((e) => e.extension, {
    id: "extension",
    header: "Ext",
    size: 70,
    minSize: 56,
    cell: ({ getValue }) => <span className="block truncate">{getValue() ?? ""}</span>,
  }),
  helper.accessor((e) => e.node.displayPath, {
    id: "path",
    header: "Path",
    size: 320,
    minSize: 160,
    cell: ({ getValue }) => (
      <span
        className="text-muted-foreground block truncate font-mono text-[11px]"
        title={getValue()}
      >
        {getValue()}
      </span>
    ),
  }),
  helper.accessor((e) => e.node.createdAt, {
    id: "createdAt",
    header: "Created",
    size: 150,
    minSize: 120,
    cell: ({ getValue }) => (
      <span className="block truncate tabular-nums">{timestamp(getValue())}</span>
    ),
  }),
  helper.accessor((e) => e.node.attributes, {
    id: "attributes",
    header: "Attributes",
    size: 90,
    minSize: 70,
    enableSorting: false,
    cell: ({ getValue }) => (
      <span className="block font-mono text-[11px]">{formatAttributes(getValue())}</span>
    ),
  }),
  helper.accessor((e) => identityLabel(e), {
    id: "identity",
    header: "Identity / links",
    size: 190,
    minSize: 120,
    enableSorting: false,
    cell: ({ getValue }) => (
      <span className="block truncate font-mono text-[11px]">{getValue()}</span>
    ),
  }),
  helper.accessor((e) => e.errorCount, {
    id: "errors",
    header: "Errors",
    size: 70,
    minSize: 60,
    enableSorting: false,
    cell: ({ getValue }) => (
      <span className="block text-right tabular-nums">
        {getValue() > 0 ? formatCount(getValue()) : ""}
      </span>
    ),
  }),
]);
