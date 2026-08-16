import { describe, expect, it } from "vitest";

import { hashForRoute, routeFromHash } from "../routes";

describe("hash routes", () => {
  it("parses ids, scan parameters and falls back to home", () => {
    expect(routeFromHash("")).toEqual({ id: "home" });
    expect(routeFromHash("#/settings")).toEqual({ id: "settings" });
    expect(routeFromHash("#/scans/scan-abc_1")).toEqual({ id: "scans", scanId: "scan-abc_1" });
    expect(routeFromHash("#/scans/../etc")).toEqual({ id: "scans" });
    expect(routeFromHash("#/nope/whatever")).toEqual({ id: "home" });
    expect(routeFromHash("#/home/scan-1")).toEqual({ id: "home" });
  });

  it("round-trips", () => {
    for (const route of [
      { id: "home" as const },
      { id: "scans" as const, scanId: "scan-1" },
      { id: "scans" as const, scanId: "scan-1", view: "files" as const },
      {
        id: "scans" as const,
        scanId: "scan-1",
        view: "treemap" as const,
        params: { scope: "12", size: "allocated", q: "a b&c=d" },
      },
    ]) {
      expect(routeFromHash(hashForRoute(route))).toEqual(route);
    }
  });

  it("parses workspace view and params, ignoring unknown views and bad keys", () => {
    expect(routeFromHash("#/scans/scan-1/files?scope=3&size=allocated")).toEqual({
      id: "scans",
      scanId: "scan-1",
      view: "files",
      params: { scope: "3", size: "allocated" },
    });
    expect(routeFromHash("#/scans/scan-1/nope?scope=3")).toEqual({ id: "scans", scanId: "scan-1" });
    expect(routeFromHash("#/scans/scan-1/age?__proto__=x&BAD-KEY=1&ok=2")).toEqual({
      id: "scans",
      scanId: "scan-1",
      view: "age",
      params: { ok: "2" },
    });
    expect(routeFromHash("#/scans/scan-1?scope=" + "9".repeat(600))).toEqual({
      id: "scans",
      scanId: "scan-1",
    });
  });
});
