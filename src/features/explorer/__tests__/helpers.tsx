import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render } from "@testing-library/react";
import type { ReactElement } from "react";

import { App } from "@/app/App";
import { ThemeProvider } from "@/app/theme";
import { BackendProvider, MOCK_NOW, createMockBackend, type OmniSpaceBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import type {
  AgeBucket,
  DirectoryStats,
  ExtensionStat,
  FileRecord,
  NodeEntry,
  OwnerStat,
  Page,
  PageRequest,
  ScanErrorEntry,
  ScanSummary,
  ScopeSummary,
} from "@/lib/tauri";
import { MAX_BREAKDOWN_LIMIT, MAX_PAGE_SIZE } from "@/lib/tauri";

/** One IPC-shaped call the UI made against the backend. */
export interface RecordedCall {
  method: string;
  /** Rows the caller asked for (page limit or breakdown limit); `null` when the method has no size. */
  requested: number | null;
  /** Rows actually returned (array-valued results). */
  returned: number;
  args: unknown;
}

const QUERY_METHODS = [
  "getScopeSummary",
  "listChildren",
  "getLargestFiles",
  "searchNodes",
  "getExtensionBreakdown",
  "getAgeBreakdown",
  "getOwnerBreakdown",
  "getScanErrors",
  "getNodeAncestry",
] as const;

function requestedSize(method: string, args: unknown): number | null {
  const a = args as Record<string, unknown>;
  if (method === "listChildren" || method === "getScanErrors") return (a.page as PageRequest).limit;
  if (method === "searchNodes")
    return ((a.request as { page: PageRequest }).page as PageRequest).limit;
  if (method === "getLargestFiles" || method === "getExtensionBreakdown") return a.limit as number;
  if (method === "getOwnerBreakdown") return (a.request as { limit: number }).limit;
  return null;
}

function returnedSize(result: unknown): number {
  if (Array.isArray(result)) return result.length;
  const r = result as Record<string, unknown>;
  if (Array.isArray(r?.items)) return (r.items as unknown[]).length;
  const page = r?.page as { items?: unknown[] } | undefined;
  if (page && Array.isArray(page.items)) return page.items.length;
  const buckets = r?.buckets as unknown[] | undefined;
  if (Array.isArray(buckets)) return buckets.length;
  return 0;
}

/**
 * Wraps a backend so every query call is recorded (method, requested size,
 * returned size). Tests assert the requested size never exceeds the Rust
 * clamps and that no call asks for "everything".
 */
export function recordingBackend(inner: OmniSpaceBackend): {
  backend: OmniSpaceBackend;
  calls: RecordedCall[];
} {
  const calls: RecordedCall[] = [];
  const backend = { ...inner } as OmniSpaceBackend;
  for (const method of QUERY_METHODS) {
    const original = inner[method] as (args: unknown) => Promise<unknown>;
    (backend as unknown as Record<string, unknown>)[method] = async (args: unknown) => {
      const requested = requestedSize(method, args);
      const result = await original.call(inner, args);
      calls.push({ method, requested, returned: returnedSize(result), args });
      return result;
    };
  }
  return { backend, calls };
}

export function assertBounded(calls: RecordedCall[]) {
  expect(calls.length).toBeGreaterThan(0);
  for (const call of calls) {
    if (call.method === "getScopeSummary" || call.method === "getAgeBreakdown") continue;
    if (call.method === "getNodeAncestry") {
      expect(call.returned).toBeLessThanOrEqual(512);
      continue;
    }
    expect(call.requested, `${call.method} must send an explicit limit`).not.toBeNull();
    const cap =
      call.method === "listChildren" ||
      call.method === "searchNodes" ||
      call.method === "getScanErrors"
        ? MAX_PAGE_SIZE
        : MAX_BREAKDOWN_LIMIT;
    expect(call.requested!, `${call.method} limit`).toBeLessThanOrEqual(cap);
    expect(call.returned, `${call.method} returned rows`).toBeLessThanOrEqual(call.requested!);
  }
}

// ---------------------------------------------------------------------------
// Synthetic "two million rows" backend
// ---------------------------------------------------------------------------

export const BIG_SCAN_ID = "scan-big-2m";
export const BIG_TOTAL_ROWS = 2_000_001;
const BIG_FILES = 1_920_000;
const BIG_DIRS = 80_000;
/** Every directory reports this many direct children (bounded paging matters). */
export const BIG_CHILDREN_PER_DIR = 25_000;
const DAY_MS = 86_400_000;

export const bigScan: ScanSummary = {
  scanId: BIG_SCAN_ID,
  displayName: "Big fixture (2M rows)",
  displayPath: "D:\\Big",
  targetKind: "localFolder",
  state: "completed",
  source: "local",
  profile: "admin",
  startedAt: "2026-08-15T10:00:00Z",
  completedAt: "2026-08-15T10:20:00Z",
  fileCount: BIG_FILES,
  folderCount: BIG_DIRS + 1,
  logicalBytes: 8_000_000_000_000,
  allocatedBytes: 8_100_000_000_000,
  errorCount: 450,
};

function record(id: number, parentId: number | null, isDir: boolean): FileRecord {
  const depth = parentId === null ? 0 : parentId === 1 ? 1 : 2;
  const name = parentId === null ? "D:\\Big" : isDir ? `dir-${id}` : `file-${id}.bin`;
  return {
    nodeId: id,
    parentId,
    depth,
    name,
    displayPath: parentId === null ? name : `D:\\Big\\${name}`,
    objectType: isDir ? "directory" : "file",
    logicalSize: isDir ? 0 : 1_000_000 + (id % 977) * 4096,
    allocatedSize: isDir ? null : 1_003_520 + (id % 977) * 4096,
    createdAt: MOCK_NOW.getTime() - 500 * DAY_MS,
    modifiedAt: MOCK_NOW.getTime() - (id % 900) * DAY_MS,
    attributes: isDir ? 0x10 : 0x20,
    reparseTag: null,
    ownerSid: `S-1-5-21-1-1-1-${1000 + (id % 40)}`,
    fileIdentity: null,
    hardLinkCount: 1,
  };
}

function dirStats(id: number): DirectoryStats {
  const files = id === 1 ? BIG_FILES : BIG_CHILDREN_PER_DIR;
  return {
    nodeId: id,
    fileCount: files,
    folderCount: id === 1 ? BIG_DIRS : 0,
    logicalBytes: id === 1 ? bigScan.logicalBytes : 40_000_000_000 - (id % 50) * 100_000_000,
    allocatedBytesKnown: id === 1 ? bigScan.allocatedBytes! : 40_500_000_000,
    allocatedUnknownCount: 0,
    errorCount: id % 97 === 0 ? 3 : 0,
    newestModifiedAt: MOCK_NOW.getTime(),
  };
}

function entry(id: number, parentId: number | null, isDir: boolean): NodeEntry {
  const node = record(id, parentId, isDir);
  return {
    node,
    extension: isDir ? null : "bin",
    stats: isDir ? dirStats(id) : undefined,
    errorCount: isDir ? dirStats(id).errorCount : 0,
  };
}

/** Deterministic child ids of a directory: dirs 2..80001 under root, files after. */
function childAt(parentId: number, index: number): { id: number; isDir: boolean } {
  if (parentId === 1) {
    return index < BIG_DIRS
      ? { id: 2 + index, isDir: true }
      : { id: 2 + BIG_DIRS + (index - BIG_DIRS), isDir: false };
  }
  return { id: 100_000 + parentId * BIG_CHILDREN_PER_DIR + index, isDir: false };
}

function slice(total: number, page: PageRequest): number[] {
  const limit = Math.min(MAX_PAGE_SIZE, Math.max(1, page.limit));
  const start = Math.max(0, page.offset);
  const out: number[] = [];
  for (let i = start; i < Math.min(total, start + limit); i++) out.push(i);
  return out;
}

/**
 * Backend that claims 2,000,001 rows and synthesises pages on demand: it never
 * materialises the tree, so any component that asked for "everything" would
 * either receive a clamped page (proving the clamp) or hang the test.
 */
export function createBigBackend(): OmniSpaceBackend {
  const base = createMockBackend({
    tickMs: null,
    latencyMs: 0,
    storage: memoryStorage(),
    seed: false,
  });
  const summary = (nodeId: number | null): ScopeSummary => {
    const stats = dirStats(nodeId ?? 1);
    return {
      scanId: BIG_SCAN_ID,
      nodeId,
      fileCount: stats.fileCount,
      folderCount: stats.folderCount,
      logicalBytes: stats.logicalBytes,
      allocatedBytesKnown: stats.allocatedBytesKnown,
      allocatedUnknownCount: 0,
      errorCount: nodeId === null ? bigScan.errorCount : stats.errorCount,
      newestModifiedAt: MOCK_NOW.getTime(),
      hardLinks: {
        linkEntries: 0,
        unresolvedEntries: 0,
        extraEntries: 0,
        extraLogicalBytes: 0,
        extraAllocatedBytes: 0,
      },
      partial: false,
    };
  };
  return {
    ...base,
    listScans: () => Promise.resolve([bigScan]),
    getScan: (id) =>
      id === BIG_SCAN_ID ? Promise.resolve(bigScan) : Promise.reject(new Error("unknown scan")),
    getScopeSummary: ({ nodeId }) => Promise.resolve(summary(nodeId ?? null)),
    listChildren: ({ parentId, page }) => {
      if (parentId === null) {
        return Promise.resolve({
          items: [entry(1, null, true)],
          offset: 0,
          total: 1,
          partial: false,
        });
      }
      const total = parentId === 1 ? BIG_DIRS + 200 : BIG_CHILDREN_PER_DIR;
      const items = slice(total, page).map((i) => {
        const c = childAt(parentId, i);
        return entry(c.id, parentId, c.isDir);
      });
      const result: Page<NodeEntry> = { items, offset: page.offset, total, partial: false };
      return Promise.resolve(result);
    },
    getLargestFiles: ({ limit }) => {
      const n = Math.min(MAX_BREAKDOWN_LIMIT, limit);
      return Promise.resolve({
        items: Array.from({ length: n }, (_, i) => entry(5_000_000 + i, 2, false)),
        partial: false,
      });
    },
    searchNodes: ({ request }) => {
      const matched = request.filter.nameContains ? 12_345 : BIG_TOTAL_ROWS - 1;
      const items = slice(matched, request.page).map((i) => entry(9_000_000 + i, 2, false));
      return Promise.resolve({
        page: {
          items,
          offset: request.page.offset,
          total: request.includeTotals ? matched : null,
          partial: false,
        },
        totals: request.includeTotals
          ? {
              matched,
              logicalBytes: bigScan.logicalBytes,
              allocatedBytesKnown: bigScan.allocatedBytes!,
              allocatedUnknownCount: 0,
            }
          : undefined,
      });
    },
    getExtensionBreakdown: ({ limit }) => {
      const n = Math.min(MAX_BREAKDOWN_LIMIT, limit);
      const items: ExtensionStat[] = Array.from({ length: n }, (_, i) => ({
        extension: i === 0 ? null : `ext${i}`,
        fileCount: 100_000 - i * 10,
        logicalBytes: 100_000_000_000 - i * 1_000_000_000,
        allocatedBytesKnown: 100_500_000_000 - i * 1_000_000_000,
        allocatedUnknownCount: 0,
      }));
      return Promise.resolve({ items, partial: false });
    },
    getAgeBreakdown: ({ request }) => {
      const thresholds = request.thresholdsDays?.length
        ? request.thresholdsDays
        : [30, 90, 365, 730];
      const buckets: AgeBucket[] = [];
      let lower = 0;
      for (const t of thresholds) {
        buckets.push({
          minAgeDays: lower,
          maxAgeDays: t,
          fileCount: 300_000,
          logicalBytes: 1_500_000_000_000,
          allocatedBytesKnown: 1_510_000_000_000,
          allocatedUnknownCount: 0,
        });
        lower = t;
      }
      buckets.push({
        minAgeDays: lower,
        maxAgeDays: null,
        fileCount: 400_000,
        logicalBytes: 2_000_000_000_000,
        allocatedBytesKnown: 2_010_000_000_000,
        allocatedUnknownCount: 0,
      });
      return Promise.resolve({
        buckets,
        unknownFileCount: 12,
        unknownLogicalBytes: 1_000,
        partial: false,
      });
    },
    getOwnerBreakdown: ({ request }) => {
      const n = Math.min(MAX_BREAKDOWN_LIMIT, request.limit, 40);
      const items: OwnerStat[] = Array.from({ length: n }, (_, i) => ({
        ownerSid: `S-1-5-21-1-1-1-${1000 + i}`,
        ownerName: i % 5 === 4 ? null : `CORP\\user${1000 + i}`,
        fileCount: 48_000,
        logicalBytes: 200_000_000_000 - i * 1_000_000_000,
        allocatedBytesKnown: 202_000_000_000,
        allocatedUnknownCount: 0,
        staleLogicalBytes: 50_000_000_000,
        staleFileCount: 12_000,
      }));
      return Promise.resolve({ items, partial: false });
    },
    getScanErrors: ({ page }) => {
      const items: ScanErrorEntry[] = slice(bigScan.errorCount, page).map((i) => ({
        errorId: i + 1,
        nodeId: 2 + (i % 100),
        path: `D:\\Big\\dir-${2 + (i % 100)}`,
        phase: "enumerate",
        osCode: 5,
        message: "Access is denied.",
      }));
      return Promise.resolve({
        items,
        offset: page.offset,
        total: bigScan.errorCount,
        partial: false,
      });
    },
    getNodeAncestry: ({ nodeId }) => {
      if (nodeId === 1) return Promise.resolve([entry(1, null, true)]);
      if (nodeId >= 2 && nodeId < 2 + BIG_DIRS)
        return Promise.resolve([entry(1, null, true), entry(nodeId, 1, true)]);
      return Promise.resolve([entry(1, null, true), entry(2, 1, true), entry(nodeId, 2, false)]);
    },
  };
}

export function renderApp(backend: OmniSpaceBackend, hash: string) {
  window.location.hash = hash;
  return render(<App backend={backend} />);
}

export function renderWithProviders(ui: ReactElement, backend: OmniSpaceBackend) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>{ui}</ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
}

/** Give the virtualizer a real-looking viewport in jsdom (600px tall grid body). */
export function stubGridViewport(height = 600) {
  const isGrid = (el: HTMLElement) => el.getAttribute("role") === "grid";
  const props: PropertyDescriptorMap = {
    offsetHeight: {
      configurable: true,
      get(this: HTMLElement) {
        return isGrid(this) ? height : 0;
      },
    },
    offsetWidth: {
      configurable: true,
      get(this: HTMLElement) {
        return isGrid(this) ? 1200 : 0;
      },
    },
    clientHeight: {
      configurable: true,
      get(this: HTMLElement) {
        return isGrid(this) ? height : 0;
      },
    },
  };
  const originals = Object.fromEntries(
    Object.keys(props).map((k) => [k, Object.getOwnPropertyDescriptor(HTMLElement.prototype, k)]),
  );
  Object.defineProperties(HTMLElement.prototype, props);
  return () => {
    for (const k of Object.keys(props)) {
      const original = originals[k];
      if (original) Object.defineProperty(HTMLElement.prototype, k, original);
      else delete (HTMLElement.prototype as unknown as Record<string, unknown>)[k];
    }
  };
}
