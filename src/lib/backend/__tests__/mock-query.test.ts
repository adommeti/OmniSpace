import { describe, expect, it } from "vitest";

import { MAX_BREAKDOWN_LIMIT, MAX_PAGE_SIZE, type NodeEntry } from "@/lib/tauri";

import { MOCK_NOW, createSeedScans } from "../mock/seed";
import { MockQueryEngine, buildMockTree } from "../mock/query";

const scans = createSeedScans(MOCK_NOW);
const completed = scans.find((s) => s.scanId === "scan-completed-01")!;
const withErrors = scans.find((s) => s.scanId === "scan-errors-01")!;
const running = scans.find((s) => s.scanId === "scan-running-01")!;

function engine() {
  return new MockQueryEngine(
    { getScan: (id) => scans.find((s) => s.scanId === id) },
    () => MOCK_NOW,
  );
}

describe("mock query engine (in-process stand-in for the Rust query service)", () => {
  it("builds a bounded, deterministic tree whose bytes match the scan summary", () => {
    const a = buildMockTree(completed, MOCK_NOW.getTime());
    const b = buildMockTree(completed, MOCK_NOW.getTime());
    expect(a.nodes.length).toBe(b.nodes.length);
    expect(a.nodes.length).toBeLessThanOrEqual(30_000);
    expect(a.nodes.length).toBeGreaterThan(1_000);
    expect(a.nodes[0]!.record.nodeId).toBe(1);
    expect(a.nodes[0]!.record.parentId).toBeNull();
    const root = a.stats.get(1)!;
    // Scaled so the tree total equals the scan's logical bytes (±rounding).
    expect(
      Math.abs(root.logicalBytes - completed.logicalBytes) / completed.logicalBytes,
    ).toBeLessThan(1e-6);
    // Parents always precede children; every child points at an existing parent.
    for (const n of a.nodes) {
      if (n.record.parentId !== null) expect(n.record.parentId).toBeLessThan(n.record.nodeId);
    }
  });

  it("clamps pages/limits like Rust and sorts server-side with nulls last", () => {
    const q = engine();
    const rootPage = q.listChildren(
      completed.scanId,
      null,
      { key: "name", direction: "asc" },
      { offset: 0, limit: 10 },
    );
    expect(rootPage.items).toHaveLength(1);
    expect(rootPage.total).toBe(1);

    const huge = q.listChildren(
      completed.scanId,
      1,
      { key: "logicalSize", direction: "desc" },
      { offset: 0, limit: 999_999 },
    );
    expect(huge.items.length).toBeLessThanOrEqual(MAX_PAGE_SIZE);
    const sizes = huge.items.map((e) => (e.stats ? e.stats.logicalBytes : e.node.logicalSize));
    for (let i = 1; i < sizes.length; i++) expect(sizes[i - 1]!).toBeGreaterThanOrEqual(sizes[i]!);

    const byAlloc = q.listChildren(
      completed.scanId,
      1,
      { key: "allocatedSize", direction: "asc" },
      { offset: 0, limit: MAX_PAGE_SIZE },
    );
    const nullIndex = byAlloc.items.findIndex((e) =>
      e.stats ? false : e.node.allocatedSize === null,
    );
    const lastNonNull = byAlloc.items
      .map((e) => (e.stats ? true : e.node.allocatedSize !== null))
      .lastIndexOf(true);
    if (nullIndex !== -1) expect(nullIndex).toBeGreaterThan(lastNonNull);

    const ext = q.extensionBreakdown(completed.scanId, null, 10_000);
    expect(ext.items.length).toBeLessThanOrEqual(MAX_BREAKDOWN_LIMIT);
    for (let i = 1; i < ext.items.length; i++)
      expect(ext.items[i - 1]!.logicalBytes).toBeGreaterThanOrEqual(ext.items[i]!.logicalBytes);
  });

  it("puts unknown modifiedAt last under asc too, matching the Rust NULLS LAST contract", () => {
    const q = engine();
    const tree = buildMockTree(completed, MOCK_NOW.getTime());
    const nullCount = tree.nodes.filter(
      (n) => n.record.objectType === "file" && n.record.modifiedAt === null,
    ).length;
    expect(nullCount).toBeGreaterThan(0);
    const head = q.searchNodes(completed.scanId, {
      filter: { objectTypes: ["file"] },
      sort: { key: "modifiedAt", direction: "asc" },
      page: { offset: 0, limit: 10 },
      includeTotals: true,
    });
    expect(head.page.items.every((e) => e.node.modifiedAt !== null)).toBe(true);
    const total = head.totals!.matched;
    const tail = q
      .searchNodes(completed.scanId, {
        filter: { objectTypes: ["file"] },
        sort: { key: "modifiedAt", direction: "asc" },
        page: { offset: Math.max(0, total - MAX_PAGE_SIZE), limit: MAX_PAGE_SIZE },
      })
      .page.items.map((e) => e.node.modifiedAt);
    const firstNull = tail.indexOf(null);
    expect(firstNull).toBe(tail.length - nullCount);
    expect(tail.slice(firstNull).every((t) => t === null)).toBe(true);
    for (let i = 1; i < firstNull; i++) expect(tail[i - 1]!).toBeLessThanOrEqual(tail[i]!);
  });

  it("scopes searches to descendants and applies every filter field", () => {
    const q = engine();
    const rootChildren = q.listChildren(
      completed.scanId,
      1,
      { key: "logicalSize", direction: "desc" },
      { offset: 0, limit: 50 },
    );
    const dir = rootChildren.items.find((e) => e.node.objectType === "directory")!;
    const scoped = q.searchNodes(completed.scanId, {
      filter: { scope: dir.node.nodeId, objectTypes: ["file"] },
      sort: { key: "name", direction: "asc" },
      page: { offset: 0, limit: 100 },
      includeTotals: true,
    });
    expect(scoped.totals!.matched).toBe(dir.stats!.fileCount);
    for (const e of scoped.page.items)
      expect(e.node.displayPath.startsWith(dir.node.displayPath + "\\")).toBe(true);

    const vhdx = q.searchNodes(completed.scanId, {
      filter: { extensions: ["vhdx"], minLogicalSize: 1, olderThanDays: undefined } as never,
      sort: { key: "logicalSize", direction: "desc" },
      page: { offset: 0, limit: 20 },
    });
    for (const e of vhdx.page.items) expect(e.extension).toBe("vhdx");
    expect(vhdx.page.total).toBeNull();

    const errors = q.searchNodes(withErrors.scanId, {
      filter: { hasErrors: true },
      sort: { key: "path", direction: "asc" },
      page: { offset: 0, limit: 5 },
      includeTotals: true,
    });
    expect(errors.totals!.matched).toBeGreaterThan(0);
    for (const e of errors.page.items) expect(e.errorCount).toBeGreaterThan(0);

    const staleBefore = MOCK_NOW.getTime() - 365 * 86_400_000;
    const stale = q.searchNodes(completed.scanId, {
      filter: { modifiedBefore: staleBefore, objectTypes: ["file"] },
      sort: { key: "modifiedAt", direction: "desc" },
      page: { offset: 0, limit: 10 },
    });
    for (const e of stale.page.items) expect(e.node.modifiedAt!).toBeLessThan(staleBefore);

    expect(() =>
      q.searchNodes(completed.scanId, {
        filter: { extensions: Array.from({ length: 201 }, (_, i) => `e${i}`) },
        sort: { key: "name", direction: "asc" },
        page: { offset: 0, limit: 1 },
      }),
    ).toThrow();
  });

  it("reports the scan's own counters at the root and rollups for sub-scopes", () => {
    const q = engine();
    const root = q.scopeSummary(completed.scanId, null);
    expect(root.fileCount).toBe(completed.fileCount);
    expect(root.logicalBytes).toBe(completed.logicalBytes);
    expect(root.partial).toBe(false);
    const child = q.listChildren(
      completed.scanId,
      1,
      { key: "logicalSize", direction: "desc" },
      { offset: 0, limit: 1 },
    ).items[0]!;
    const sub = q.scopeSummary(completed.scanId, child.node.nodeId);
    expect(sub.logicalBytes).toBe(child.stats!.logicalBytes);
    expect(sub.fileCount).toBe(child.stats!.fileCount);
    expect(() => q.scopeSummary(completed.scanId, 99_999_999)).toThrow();
  });

  it("owner and age breakdowns respect scope, staleness and unresolved SIDs", () => {
    const q = engine();
    const owners = q.ownerBreakdown(withErrors.scanId, {
      staleAfterDays: 365,
      now: MOCK_NOW.getTime(),
      limit: 100,
    });
    expect(owners.items.length).toBeGreaterThan(5);
    expect(owners.items.some((o) => o.ownerName === null && o.ownerSid !== null)).toBe(true);
    expect(owners.items.some((o) => o.ownerName?.startsWith("CORP\\"))).toBe(true);
    for (const o of owners.items) expect(o.staleLogicalBytes).toBeLessThanOrEqual(o.logicalBytes);
    // Standard profile: owners not collected → single null group.
    const none = q.ownerBreakdown(completed.scanId, {
      staleAfterDays: 365,
      now: MOCK_NOW.getTime(),
      limit: 100,
    });
    expect(none.items.every((o) => o.ownerSid === null)).toBe(true);

    const age = q.ageBreakdown(completed.scanId, { now: MOCK_NOW.getTime() });
    expect(age.buckets.map((b) => b.maxAgeDays)).toEqual([30, 90, 365, 730, null]);
    const custom = q.ageBreakdown(completed.scanId, {
      now: MOCK_NOW.getTime(),
      thresholdsDays: [200],
    });
    expect(custom.buckets).toHaveLength(2);
    const total = (b: typeof age.buckets) => b.reduce((a, x) => a + x.fileCount, 0);
    expect(total(custom.buckets)).toBe(total(age.buckets));
  });

  it("pages errors, resolves ancestry root-first and marks running scans partial", () => {
    const q = engine();
    const errors = q.scanErrors(withErrors.scanId, { offset: 0, limit: 50 });
    expect(errors.total).toBe(withErrors.errorCount);
    expect(errors.items).toHaveLength(50);
    const deep = q.searchNodes(completed.scanId, {
      filter: { objectTypes: ["file"] },
      sort: { key: "path", direction: "desc" },
      page: { offset: 0, limit: 1 },
    }).page.items[0]!;
    const chain: NodeEntry[] = q.nodeAncestry(completed.scanId, deep.node.nodeId);
    expect(chain[0]!.node.nodeId).toBe(1);
    expect(chain[chain.length - 1]!.node.nodeId).toBe(deep.node.nodeId);
    expect(chain).toHaveLength(deep.node.depth + 1);

    const partial = q.listChildren(
      running.scanId,
      1,
      { key: "logicalSize", direction: "desc" },
      { offset: 0, limit: 5 },
    );
    expect(partial.partial).toBe(true);
    for (const e of partial.items) expect(e.stats).toBeUndefined();
    expect(q.scopeSummary(running.scanId, null).partial).toBe(true);
    expect(() => q.scopeSummary("scan-failed-01", null)).toThrow();
  });
});
