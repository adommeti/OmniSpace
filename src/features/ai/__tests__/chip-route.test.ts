import { describe, expect, it } from "vitest";

import type { ToolChip } from "@/lib/tauri";

import { chipToRoute } from "../chip-route";

function chip(overrides: Partial<ToolChip> = {}): ToolChip {
  return {
    label: "Owner analysis · 365d",
    scanId: "scan-1",
    view: "owners",
    params: [["stale", "365"]],
    ...overrides,
  };
}

describe("tool chip routes", () => {
  it("turns a valid chip into a scan-workspace route", () => {
    expect(chipToRoute(chip())).toEqual({
      id: "scans",
      scanId: "scan-1",
      view: "owners",
      params: { stale: "365" },
    });
  });

  it("omits params entirely when the chip carries none", () => {
    expect(chipToRoute(chip({ params: [] }))).toEqual({
      id: "scans",
      scanId: "scan-1",
      view: "owners",
    });
  });

  /**
   * Chips arrive over IPC alongside model output. Even though the backend
   * builds them from resolved arguments, a chip that does not describe a real
   * view must not become a link (ADR-014 decision 5).
   */
  it("rejects a view this app does not have", () => {
    expect(chipToRoute(chip({ view: "shell" as ToolChip["view"] }))).toBeNull();
    expect(chipToRoute(chip({ view: "" as ToolChip["view"] }))).toBeNull();
  });

  it("rejects a scan id that is not shaped like one", () => {
    expect(chipToRoute(chip({ scanId: "../../etc/passwd" }))).toBeNull();
    expect(chipToRoute(chip({ scanId: "" }))).toBeNull();
    expect(chipToRoute(chip({ scanId: "a".repeat(81) }))).toBeNull();
  });

  it("drops parameters that are not part of the workspace route contract", () => {
    const route = chipToRoute(
      chip({
        params: [
          ["stale", "365"],
          ["__proto__", "polluted"],
          ["redirect", "https://example.test"],
          ["onerror", "alert(1)"],
        ],
      }),
    );
    expect(route?.params).toEqual({ stale: "365" });
  });

  it("drops empty and oversized parameter values", () => {
    const route = chipToRoute(
      chip({
        params: [
          ["stale", ""],
          ["q", "x".repeat(513)],
          ["scope", "12"],
        ],
      }),
    );
    expect(route?.params).toEqual({ scope: "12" });
  });
});
