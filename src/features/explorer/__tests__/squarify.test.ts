import { describe, expect, it } from "vitest";

import { squarify } from "../treemap/squarify";

describe("squarified treemap layout", () => {
  it("gives every positive item an area proportional to its value inside the bounds", () => {
    const items = [500, 300, 120, 50, 20, 7, 3, 0, -4].map((v, i) => ({ id: i, v }));
    const bounds = { x: 10, y: 20, width: 800, height: 400 };
    const layout = squarify(items, (i) => i.v, bounds, 0);
    expect(layout).toHaveLength(7); // zero/negative dropped
    const total = 1000;
    for (const { item, rect } of layout) {
      expect(rect.x).toBeGreaterThanOrEqual(bounds.x - 1e-6);
      expect(rect.y).toBeGreaterThanOrEqual(bounds.y - 1e-6);
      expect(rect.x + rect.width).toBeLessThanOrEqual(bounds.x + bounds.width + 1e-6);
      expect(rect.y + rect.height).toBeLessThanOrEqual(bounds.y + bounds.height + 1e-6);
      const expected = (item.v / total) * bounds.width * bounds.height;
      expect(Math.abs(rect.width * rect.height - expected)).toBeLessThan(1e-6 * expected + 1e-6);
    }
    // No overlaps: pairwise intersection area is zero.
    for (let i = 0; i < layout.length; i++) {
      for (let j = i + 1; j < layout.length; j++) {
        const a = layout[i]!.rect;
        const b = layout[j]!.rect;
        const w = Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x);
        const h = Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y);
        expect(Math.max(0, w) * Math.max(0, h)).toBeLessThan(1e-6);
      }
    }
  });

  it("handles empty input and degenerate bounds", () => {
    expect(squarify([], () => 1, { x: 0, y: 0, width: 100, height: 100 })).toEqual([]);
    expect(squarify([1, 2], (v) => v, { x: 0, y: 0, width: 0, height: 100 })).toEqual([]);
    const single = squarify([42], (v) => v, { x: 0, y: 0, width: 100, height: 50 }, 2);
    expect(single).toHaveLength(1);
    expect(single[0]!.rect).toEqual({ x: 2, y: 2, width: 96, height: 46 });
  });
});
