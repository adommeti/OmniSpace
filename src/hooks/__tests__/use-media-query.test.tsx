import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { installMatchMedia, setViewportWidth } from "@/test/match-media";

import { BREAKPOINTS, useMediaQuery } from "../use-media-query";

describe("useMediaQuery", () => {
  it("tracks viewport changes", () => {
    installMatchMedia(1024);
    const { result } = renderHook(() => useMediaQuery(BREAKPOINTS.standard));
    expect(result.current).toBe(false);
    act(() => setViewportWidth(1440));
    expect(result.current).toBe(true);
    act(() => setViewportWidth(1100));
    expect(result.current).toBe(false);
  });
});
