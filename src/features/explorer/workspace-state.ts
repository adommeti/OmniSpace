import type { WorkspaceView } from "@/app/routes";
import { DEFAULT_WORKSPACE_VIEW, WORKSPACE_VIEWS } from "@/app/routes";
import type { NodeFilter, NodeSortKey, ObjectType, SortDirection, SortSpec } from "@/lib/tauri";

/** Which byte figure the whole workspace shows (UX_SPEC §6 global toggle). */
export type SizeMode = "logical" | "allocated";

export const SIZE_MODES: readonly SizeMode[] = ["logical", "allocated"];

/**
 * File-grid filter as the user sees it. Everything is optional; the grid maps
 * it onto a `NodeFilter` (plus the current scope) for `search_nodes`.
 * `olderThanDays`/`newerThanDays` are relative so a restored URL stays
 * meaningful tomorrow.
 */
export interface FilesFilter {
  nameContains?: string;
  extensions?: string[];
  ownerSids?: string[];
  minLogicalSize?: number;
  maxLogicalSize?: number;
  olderThanDays?: number;
  newerThanDays?: number;
  objectTypes?: ObjectType[];
  hasErrors?: boolean;
}

export const NODE_SORT_KEYS: readonly NodeSortKey[] = [
  "name",
  "logicalSize",
  "allocatedSize",
  "modifiedAt",
  "createdAt",
  "extension",
  "path",
];

const OBJECT_TYPES: readonly ObjectType[] = ["file", "directory", "reparsePoint", "other"];

/** Everything the URL restores for one scan workspace. */
export interface WorkspaceState {
  view: WorkspaceView;
  /** `null` = whole scan (root). */
  scopeId: number | null;
  sizeMode: SizeMode;
  filter: FilesFilter;
  sort: SortSpec;
  /** Zero-based page of the files grid. */
  page: number;
  /** Age view: custom "older than" threshold in days. */
  olderThanDays: number;
  /** Owners view: staleness threshold in days. */
  staleAfterDays: number;
}

export const DEFAULT_SORT: SortSpec = { key: "logicalSize", direction: "desc" };
export const DEFAULT_OLDER_THAN_DAYS = 365;
export const DEFAULT_STALE_AFTER_DAYS = 365;

export const DEFAULT_WORKSPACE_STATE: WorkspaceState = {
  view: DEFAULT_WORKSPACE_VIEW,
  scopeId: null,
  sizeMode: "logical",
  filter: {},
  sort: DEFAULT_SORT,
  page: 0,
  olderThanDays: DEFAULT_OLDER_THAN_DAYS,
  staleAfterDays: DEFAULT_STALE_AFTER_DAYS,
};

const MAX_LIST = 50;
const MAX_TEXT = 200;
const MAX_DAYS = 36_500;

function intParam(raw: string | undefined, min: number, max: number): number | undefined {
  if (raw === undefined) return undefined;
  if (!/^\d{1,15}$/.test(raw)) return undefined;
  const n = Number(raw);
  return Number.isSafeInteger(n) && n >= min && n <= max ? n : undefined;
}

function listParam<T extends string>(
  raw: string | undefined,
  accept: (value: string) => value is T,
): T[] | undefined {
  if (!raw) return undefined;
  const out = raw
    .split(",")
    .map((s) => s.trim())
    .filter((s): s is T => s.length > 0 && s.length <= 64 && accept(s));
  return out.length > 0 ? [...new Set(out)].slice(0, MAX_LIST) : undefined;
}

const isExtension = (v: string): v is string => /^[a-z0-9_.+~-]{1,32}$/.test(v) || v === "-";
const isSid = (v: string): v is string => /^S-1-\d+(-\d+)+$/.test(v) || v === "-";
const isObjectType = (v: string): v is ObjectType => (OBJECT_TYPES as string[]).includes(v);

/**
 * Parse route params into workspace state. Anything malformed falls back to
 * the default for that field (never throws): a shared link with a stale or
 * hand-edited parameter still opens the workspace.
 */
export function workspaceStateFromRoute(
  view: WorkspaceView | undefined,
  params: Readonly<Record<string, string>> | undefined,
): WorkspaceState {
  const p = params ?? {};
  const filter: FilesFilter = {};
  const q = p.q?.slice(0, MAX_TEXT);
  if (q) filter.nameContains = q;
  const ext = listParam(p.ext, isExtension);
  if (ext) filter.extensions = ext.map((e) => (e === "-" ? "" : e));
  const owner = listParam(p.owner, isSid);
  if (owner) filter.ownerSids = owner.filter((o) => o !== "-");
  const min = intParam(p.min, 0, Number.MAX_SAFE_INTEGER);
  if (min !== undefined) filter.minLogicalSize = min;
  const max = intParam(p.max, 0, Number.MAX_SAFE_INTEGER);
  if (max !== undefined) filter.maxLogicalSize = max;
  const older = intParam(p.older, 1, MAX_DAYS);
  if (older !== undefined) filter.olderThanDays = older;
  const newer = intParam(p.newer, 1, MAX_DAYS);
  if (newer !== undefined) filter.newerThanDays = newer;
  const types = listParam(p.types, isObjectType);
  if (types) filter.objectTypes = types;
  if (p.errors === "1") filter.hasErrors = true;
  else if (p.errors === "0") filter.hasErrors = false;

  const sortKey = (NODE_SORT_KEYS as string[]).includes(p.sort ?? "")
    ? (p.sort as NodeSortKey)
    : DEFAULT_SORT.key;
  const dir: SortDirection =
    p.dir === "asc" || p.dir === "desc" ? p.dir : sortKey === DEFAULT_SORT.key ? "desc" : "asc";

  return {
    view:
      view && (WORKSPACE_VIEWS as readonly string[]).includes(view) ? view : DEFAULT_WORKSPACE_VIEW,
    scopeId: intParam(p.scope, 1, Number.MAX_SAFE_INTEGER) ?? null,
    sizeMode: p.size === "allocated" ? "allocated" : "logical",
    filter,
    sort: { key: sortKey, direction: dir },
    page: intParam(p.page, 0, 1_000_000) ?? 0,
    olderThanDays: intParam(p.olderThan, 1, MAX_DAYS) ?? DEFAULT_OLDER_THAN_DAYS,
    staleAfterDays: intParam(p.stale, 1, MAX_DAYS) ?? DEFAULT_STALE_AFTER_DAYS,
  };
}

/** Inverse of `workspaceStateFromRoute`; defaults are omitted so URLs stay short. */
export function routeParamsFromWorkspaceState(
  state: WorkspaceState,
): Record<string, string> | undefined {
  const out: Record<string, string> = {};
  if (state.scopeId !== null) out.scope = String(state.scopeId);
  if (state.sizeMode !== "logical") out.size = state.sizeMode;
  const f = state.filter;
  if (f.nameContains) out.q = f.nameContains.slice(0, MAX_TEXT);
  if (f.extensions?.length) out.ext = f.extensions.map((e) => (e === "" ? "-" : e)).join(",");
  if (f.ownerSids?.length) out.owner = f.ownerSids.join(",");
  if (f.minLogicalSize !== undefined) out.min = String(f.minLogicalSize);
  if (f.maxLogicalSize !== undefined) out.max = String(f.maxLogicalSize);
  if (f.olderThanDays !== undefined) out.older = String(f.olderThanDays);
  if (f.newerThanDays !== undefined) out.newer = String(f.newerThanDays);
  if (f.objectTypes?.length) out.types = f.objectTypes.join(",");
  if (f.hasErrors !== undefined) out.errors = f.hasErrors ? "1" : "0";
  if (state.sort.key !== DEFAULT_SORT.key || state.sort.direction !== DEFAULT_SORT.direction) {
    out.sort = state.sort.key;
    out.dir = state.sort.direction;
  }
  if (state.page > 0) out.page = String(state.page);
  if (state.olderThanDays !== DEFAULT_OLDER_THAN_DAYS) out.olderThan = String(state.olderThanDays);
  if (state.staleAfterDays !== DEFAULT_STALE_AFTER_DAYS) out.stale = String(state.staleAfterDays);
  return Object.keys(out).length > 0 ? out : undefined;
}

const DAY_MS = 86_400_000;

/**
 * Server-side filter for `search_nodes` derived from the UI filter + scope.
 * `scopeId === null` means the whole scan and is sent as "no scope" (the
 * Rust side then skips the subtree CTE — a full-scan top-N sort is far cheaper
 * than probing 2M rows through the parent index).
 */
export function toNodeFilter(
  filter: FilesFilter,
  scopeId: number | null,
  nowMs: number,
): NodeFilter {
  const out: NodeFilter = {};
  if (scopeId !== null) out.scope = scopeId;
  if (filter.nameContains) out.nameContains = filter.nameContains;
  if (filter.extensions?.length) out.extensions = filter.extensions;
  if (filter.ownerSids?.length) out.ownerSids = filter.ownerSids;
  if (filter.minLogicalSize !== undefined) out.minLogicalSize = filter.minLogicalSize;
  if (filter.maxLogicalSize !== undefined) out.maxLogicalSize = filter.maxLogicalSize;
  if (filter.olderThanDays !== undefined)
    out.modifiedBefore = nowMs - filter.olderThanDays * DAY_MS;
  if (filter.newerThanDays !== undefined) out.modifiedAfter = nowMs - filter.newerThanDays * DAY_MS;
  // Files only by default: folders are navigated through the tree/treemap and
  // this keeps the 2M-row default page on the cheap `nodes`-only sort path.
  out.objectTypes = filter.objectTypes?.length ? filter.objectTypes : ["file"];
  if (filter.hasErrors !== undefined) out.hasErrors = filter.hasErrors;
  return out;
}

/** Explicit "everything" selection for the type filter (default is files only). */
export const ALL_OBJECT_TYPES: readonly ObjectType[] = [
  "file",
  "directory",
  "reparsePoint",
  "other",
];

export function countActiveFilters(filter: FilesFilter): number {
  return (Object.keys(filter) as (keyof FilesFilter)[]).filter((k) => {
    const v = filter[k];
    return Array.isArray(v) ? v.length > 0 : v !== undefined && v !== "";
  }).length;
}
