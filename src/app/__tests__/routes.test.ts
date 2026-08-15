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
    for (const route of [{ id: "home" as const }, { id: "scans" as const, scanId: "scan-1" }]) {
      expect(routeFromHash(hashForRoute(route))).toEqual(route);
    }
  });
});
