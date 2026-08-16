import { keepPreviousData, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { useEffect } from "react";

import { useBackend } from "@/lib/backend";
import type {
  AgeBreakdownRequest,
  NodeFilter,
  OwnerBreakdownRequest,
  PageRequest,
  ScanSummary,
  SortSpec,
} from "@/lib/tauri";
import { MAX_BREAKDOWN_LIMIT, MAX_PAGE_SIZE, isActiveScan } from "@/lib/tauri";

/**
 * Request budgets. Every number here is what a single component may ask the
 * backend for in one call — none of them is "all rows". Tests in
 * `__tests__/bounded-requests.test.tsx` assert the backend never sees more.
 */
export const LIMITS = {
  /** Tree: children fetched per expansion / "show more" click. */
  treePage: 100,
  /** Tree: most children ever loaded under one node before pointing to the grid. */
  treeMaxLoaded: 1_000,
  /** Files grid page-size options. */
  filesPageSizes: [100, 250, 500] as const,
  filesDefaultPageSize: 250,
  /** Treemap tiles per level; the rest is aggregated into "Other". */
  treemapTiles: 40,
  extensions: 60,
  owners: 100,
  largestFiles: 25,
  errorsPage: 200,
  overviewPreview: 8,
} as const;

// Compile-time guard that budgets respect the Rust clamps.
const _pageBound: typeof LIMITS.filesPageSizes = [100, 250, 500];
if (Math.max(..._pageBound, LIMITS.treePage, LIMITS.errorsPage) > MAX_PAGE_SIZE) {
  throw new Error("explorer page sizes exceed MAX_PAGE_SIZE");
}
if (
  Math.max(LIMITS.treemapTiles, LIMITS.extensions, LIMITS.owners, LIMITS.largestFiles) >
  MAX_BREAKDOWN_LIMIT
) {
  throw new Error("explorer breakdown limits exceed MAX_BREAKDOWN_LIMIT");
}

/** Refresh cadence for partial (still scanning) results. */
const PARTIAL_REFETCH_MS = 4_000;

export const explorerKeys = {
  all: ["explorer"] as const,
  scan: (scanId: string) => [...explorerKeys.all, scanId] as const,
  summary: (scanId: string, nodeId: number | null) =>
    [...explorerKeys.scan(scanId), "summary", nodeId] as const,
  children: (scanId: string, parentId: number | null, sort: SortSpec, page: PageRequest) =>
    [...explorerKeys.scan(scanId), "children", parentId, sort, page] as const,
  search: (
    scanId: string,
    filter: NodeFilter,
    sort: SortSpec,
    page: PageRequest,
    totals: boolean,
  ) => [...explorerKeys.scan(scanId), "search", filter, sort, page, totals] as const,
  largest: (scanId: string, scope: number | null, limit: number) =>
    [...explorerKeys.scan(scanId), "largest", scope, limit] as const,
  extensions: (scanId: string, scope: number | null, limit: number) =>
    [...explorerKeys.scan(scanId), "extensions", scope, limit] as const,
  age: (scanId: string, request: AgeBreakdownRequest) =>
    [...explorerKeys.scan(scanId), "age", request] as const,
  owners: (scanId: string, request: OwnerBreakdownRequest) =>
    [...explorerKeys.scan(scanId), "owners", request] as const,
  errors: (scanId: string, page: PageRequest) =>
    [...explorerKeys.scan(scanId), "errors", page] as const,
  ancestry: (scanId: string, nodeId: number) =>
    [...explorerKeys.scan(scanId), "ancestry", nodeId] as const,
};

function partialRefetch<T extends { partial: boolean }>(data: T | undefined) {
  return data?.partial ? PARTIAL_REFETCH_MS : false;
}

export function useScopeSummary(scanId: string, nodeId: number | null, enabled = true) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.summary(scanId, nodeId),
    queryFn: () => backend.getScopeSummary({ scanId, nodeId }),
    enabled,
    placeholderData: keepPreviousData,
    refetchInterval: (q) => partialRefetch(q.state.data),
  });
}

export function useNodeAncestry(scanId: string, nodeId: number | null) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.ancestry(scanId, nodeId ?? 0),
    queryFn: () => backend.getNodeAncestry({ scanId, nodeId: nodeId ?? 0 }),
    enabled: nodeId !== null,
    staleTime: 60_000,
  });
}

export function useChildren(
  scanId: string,
  parentId: number | null,
  sort: SortSpec,
  page: PageRequest,
  enabled = true,
) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.children(scanId, parentId, sort, page),
    queryFn: () => backend.listChildren({ scanId, parentId, sort, page }),
    enabled,
    placeholderData: keepPreviousData,
    refetchInterval: (q) => partialRefetch(q.state.data),
  });
}

/** Several child pages of one node (tree "show more"): one bounded request per page. */
export function useChildPages(
  scanId: string,
  parentId: number | null,
  sort: SortSpec,
  pageCount: number,
  pageSize: number,
  enabled: boolean,
) {
  const backend = useBackend();
  return useQueries({
    queries: Array.from({ length: Math.max(1, pageCount) }, (_, i) => {
      const page: PageRequest = { offset: i * pageSize, limit: pageSize };
      return {
        queryKey: explorerKeys.children(scanId, parentId, sort, page),
        queryFn: () => backend.listChildren({ scanId, parentId, sort, page }),
        enabled,
        placeholderData: keepPreviousData,
      };
    }),
  });
}

/**
 * One page of `search_nodes`. `poll` keeps a still-running scan's results
 * fresh; pass `false` for a query the user is not looking at — the page-0
 * request that only exists to carry the totals would otherwise re-run its
 * `COUNT`/`SUM` over the whole filtered set every few seconds while the user
 * reads page 7, on the same connection the rest of the workspace shares.
 */
export function useSearch(
  scanId: string,
  filter: NodeFilter,
  sort: SortSpec,
  page: PageRequest,
  includeTotals: boolean,
  enabled = true,
  poll = true,
) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.search(scanId, filter, sort, page, includeTotals),
    queryFn: () => backend.searchNodes({ scanId, request: { filter, sort, page, includeTotals } }),
    enabled,
    placeholderData: keepPreviousData,
    refetchInterval: (q) => (poll ? partialRefetch(q.state.data?.page) : false),
  });
}

export function useLargestFiles(
  scanId: string,
  scope: number | null,
  limit: number,
  enabled = true,
) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.largest(scanId, scope, limit),
    queryFn: () => backend.getLargestFiles({ scanId, scope, limit }),
    enabled,
    placeholderData: keepPreviousData,
    refetchInterval: (q) => partialRefetch(q.state.data),
  });
}

export function useExtensionBreakdown(
  scanId: string,
  scope: number | null,
  limit: number,
  enabled = true,
) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.extensions(scanId, scope, limit),
    queryFn: () => backend.getExtensionBreakdown({ scanId, scope, limit }),
    enabled,
    placeholderData: keepPreviousData,
    refetchInterval: (q) => partialRefetch(q.state.data),
  });
}

export function useAgeBreakdown(scanId: string, request: AgeBreakdownRequest, enabled = true) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.age(scanId, request),
    queryFn: () => backend.getAgeBreakdown({ scanId, request }),
    enabled,
    placeholderData: keepPreviousData,
    refetchInterval: (q) => partialRefetch(q.state.data),
  });
}

export function useOwnerBreakdown(scanId: string, request: OwnerBreakdownRequest, enabled = true) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.owners(scanId, request),
    queryFn: () => backend.getOwnerBreakdown({ scanId, request }),
    enabled,
    placeholderData: keepPreviousData,
    refetchInterval: (q) => partialRefetch(q.state.data),
  });
}

export function useScanErrors(scanId: string, page: PageRequest, enabled = true) {
  const backend = useBackend();
  return useQuery({
    queryKey: explorerKeys.errors(scanId, page),
    queryFn: () => backend.getScanErrors({ scanId, page }),
    enabled,
    placeholderData: keepPreviousData,
    refetchInterval: (q) => partialRefetch(q.state.data),
  });
}

/**
 * When a scan leaves an active state (finished, cancelled, failed) the
 * per-scan database changes shape (aggregates, owners) — drop everything the
 * workspace cached for it so partial results are replaced by final ones.
 */
export function useInvalidateOnScanSettled(scan: ScanSummary | undefined) {
  const client = useQueryClient();
  const scanId = scan?.scanId;
  const active = scan ? isActiveScan(scan) : undefined;
  useEffect(() => {
    if (!scanId || active !== false) return;
    void client.invalidateQueries({ queryKey: explorerKeys.scan(scanId) });
  }, [client, scanId, active]);
}
