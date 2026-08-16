import type {
  AgeBreakdown,
  AgeBreakdownRequest,
  Breakdown,
  ExtensionStat,
  NodeEntry,
  OwnerBreakdownRequest,
  OwnerStat,
  Page,
  PageRequest,
  ScanErrorEntry,
  ScopeSummary,
  SearchRequest,
  SearchResult,
  SortSpec,
} from "../dto/query";
import { COMMANDS, invokeCommand } from "../invoke";

/** Optional scope arguments are sent as `null` so Rust `Option<NodeId>` receives `None`. */
export function getScopeSummary(args: {
  scanId: string;
  nodeId?: number | null;
}): Promise<ScopeSummary> {
  return invokeCommand<ScopeSummary, { scanId: string; nodeId: number | null }>(
    COMMANDS.getScopeSummary,
    { scanId: args.scanId, nodeId: args.nodeId ?? null },
  );
}

export function listChildren(args: {
  scanId: string;
  /** `null` lists the scan root(s). */
  parentId: number | null;
  sort: SortSpec;
  page: PageRequest;
}): Promise<Page<NodeEntry>> {
  return invokeCommand<
    Page<NodeEntry>,
    { scanId: string; parentId: number | null; sort: SortSpec; page: PageRequest }
  >(COMMANDS.listChildren, args);
}

export function getLargestFiles(args: {
  scanId: string;
  scope?: number | null;
  limit: number;
}): Promise<Breakdown<NodeEntry>> {
  return invokeCommand<
    Breakdown<NodeEntry>,
    { scanId: string; scope: number | null; limit: number }
  >(COMMANDS.getLargestFiles, {
    scanId: args.scanId,
    scope: args.scope ?? null,
    limit: args.limit,
  });
}

export function searchNodes(args: {
  scanId: string;
  request: SearchRequest;
}): Promise<SearchResult> {
  return invokeCommand<SearchResult, { scanId: string; request: SearchRequest }>(
    COMMANDS.searchNodes,
    args,
  );
}

export function getExtensionBreakdown(args: {
  scanId: string;
  scope?: number | null;
  limit: number;
}): Promise<Breakdown<ExtensionStat>> {
  return invokeCommand<
    Breakdown<ExtensionStat>,
    { scanId: string; scope: number | null; limit: number }
  >(COMMANDS.getExtensionBreakdown, {
    scanId: args.scanId,
    scope: args.scope ?? null,
    limit: args.limit,
  });
}

export function getAgeBreakdown(args: {
  scanId: string;
  request: AgeBreakdownRequest;
}): Promise<AgeBreakdown> {
  return invokeCommand<AgeBreakdown, { scanId: string; request: AgeBreakdownRequest }>(
    COMMANDS.getAgeBreakdown,
    args,
  );
}

export function getOwnerBreakdown(args: {
  scanId: string;
  request: OwnerBreakdownRequest;
}): Promise<Breakdown<OwnerStat>> {
  return invokeCommand<Breakdown<OwnerStat>, { scanId: string; request: OwnerBreakdownRequest }>(
    COMMANDS.getOwnerBreakdown,
    args,
  );
}

export function getScanErrors(args: {
  scanId: string;
  page: PageRequest;
}): Promise<Page<ScanErrorEntry>> {
  return invokeCommand<Page<ScanErrorEntry>, { scanId: string; page: PageRequest }>(
    COMMANDS.getScanErrors,
    args,
  );
}

/** Root-to-node chain (node last); bounded by tree depth, never siblings. */
export function getNodeAncestry(args: { scanId: string; nodeId: number }): Promise<NodeEntry[]> {
  return invokeCommand<NodeEntry[], { scanId: string; nodeId: number }>(
    COMMANDS.getNodeAncestry,
    args,
  );
}
