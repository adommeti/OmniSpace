import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, renderHook } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { BackendProvider, type OmniSpaceBackend } from "@/lib/backend";
import type { SearchResult, SortSpec } from "@/lib/tauri";

import { useSearch } from "../hooks";

const SORT: SortSpec = { key: "logicalSize", direction: "desc" };
const PAGE = { offset: 0, limit: 100 };

/** Minimal backend that always answers "still scanning". */
function partialBackend() {
  let calls = 0;
  const backend = {
    searchNodes: () => {
      calls += 1;
      const result: SearchResult = {
        page: { items: [], offset: 0, total: 1, partial: true },
        totals: {
          matched: 1,
          logicalBytes: 0,
          allocatedBytesKnown: 0,
          allocatedUnknownCount: 0,
        },
      };
      return Promise.resolve(result);
    },
  } as unknown as OmniSpaceBackend;
  return { backend, searchCalls: () => calls };
}

function wrapper(backend: OmniSpaceBackend) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return ({ children }: { children: ReactNode }) => (
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    </BackendProvider>
  );
}

async function advance(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

describe("partial-result polling", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("keeps the visible page fresh while the scan is running", async () => {
    const { backend, searchCalls } = partialBackend();
    renderHook(() => useSearch("scan-1", {}, SORT, PAGE, true), { wrapper: wrapper(backend) });
    await advance(0);
    expect(searchCalls()).toBe(1);
    // Two refresh intervals' worth of time.
    await advance(9_000);
    expect(searchCalls()).toBeGreaterThan(1);
  });

  it("stops polling a page the user is not looking at", async () => {
    // The page-0 request exists only to carry the totals while the user reads a
    // later page; re-running its COUNT over the whole filtered set every few
    // seconds would compete with the queries the user can actually see.
    const { backend, searchCalls } = partialBackend();
    renderHook(() => useSearch("scan-1", {}, SORT, PAGE, true, true, false), {
      wrapper: wrapper(backend),
    });
    await advance(0);
    expect(searchCalls()).toBe(1);
    await advance(9_000);
    expect(searchCalls()).toBe(1);
  });
});
