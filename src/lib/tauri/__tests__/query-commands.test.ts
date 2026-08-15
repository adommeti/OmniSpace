import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import * as queryCommands from "../commands/query";
import type { PageRequest, SortSpec } from "../dto/query";

/** `mockIPC` does not flip `isTauri()`; the runtime sets `globalThis.isTauri` itself. */
function setTauriRuntime(present: boolean) {
  (globalThis as { isTauri?: boolean }).isTauri = present ? true : undefined;
}

interface Captured {
  cmd: string;
  args: unknown;
}

function captureIPC(): Captured[] {
  const calls: Captured[] = [];
  mockIPC((cmd, args) => {
    calls.push({ cmd, args });
    return { ok: true };
  });
  return calls;
}

const sort: SortSpec = { key: "logicalSize", direction: "desc" };
const page: PageRequest = { offset: 0, limit: 50 };

describe("queryCommands", () => {
  beforeEach(() => {
    mockWindows("main");
    setTauriRuntime(true);
  });

  afterEach(() => {
    clearMocks();
    setTauriRuntime(false);
  });

  it("getScopeSummary sends null nodeId when absent", async () => {
    const calls = captureIPC();
    await queryCommands.getScopeSummary({ scanId: "s1" });
    expect(calls).toEqual([{ cmd: "get_scope_summary", args: { scanId: "s1", nodeId: null } }]);
  });

  it("listChildren passes parent, sort and page", async () => {
    const calls = captureIPC();
    await queryCommands.listChildren({ scanId: "s1", parentId: 7, sort, page });
    expect(calls).toEqual([
      { cmd: "list_children", args: { scanId: "s1", parentId: 7, sort, page } },
    ]);
  });

  it("getLargestFiles / getExtensionBreakdown default scope to null", async () => {
    const calls = captureIPC();
    await queryCommands.getLargestFiles({ scanId: "s1", limit: 10 });
    await queryCommands.getExtensionBreakdown({ scanId: "s1", scope: 3, limit: 20 });
    expect(calls).toEqual([
      { cmd: "get_largest_files", args: { scanId: "s1", scope: null, limit: 10 } },
      { cmd: "get_extension_breakdown", args: { scanId: "s1", scope: 3, limit: 20 } },
    ]);
  });

  it("searchNodes / getAgeBreakdown / getOwnerBreakdown forward request objects", async () => {
    const calls = captureIPC();
    const search = { filter: { extensions: ["log"] }, sort, page, includeTotals: true };
    const age = { thresholdsDays: [30, 90], now: 1_700_000_000_000 };
    const owner = { staleAfterDays: 365, now: 1_700_000_000_000, limit: 25 };
    await queryCommands.searchNodes({ scanId: "s1", request: search });
    await queryCommands.getAgeBreakdown({ scanId: "s1", request: age });
    await queryCommands.getOwnerBreakdown({ scanId: "s1", request: owner });
    expect(calls).toEqual([
      { cmd: "search_nodes", args: { scanId: "s1", request: search } },
      { cmd: "get_age_breakdown", args: { scanId: "s1", request: age } },
      { cmd: "get_owner_breakdown", args: { scanId: "s1", request: owner } },
    ]);
  });

  it("getScanErrors passes page", async () => {
    const calls = captureIPC();
    await queryCommands.getScanErrors({ scanId: "s1", page });
    expect(calls).toEqual([{ cmd: "get_scan_errors", args: { scanId: "s1", page } }]);
  });
});
