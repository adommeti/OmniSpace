/**
 * Squarified treemap layout (Bruls, Huizing, van Wijk 2000). Pure and
 * deterministic; the caller passes already-bounded, size-sorted items.
 */

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface LayoutItem<T> {
  item: T;
  rect: Rect;
}

/** Worst aspect ratio of a row of areas laid along a side of `length`. */
function worst(row: number[], length: number): number {
  if (row.length === 0 || length === 0) return Infinity;
  const sum = row.reduce((a, b) => a + b, 0);
  if (sum === 0) return Infinity;
  const max = Math.max(...row);
  const min = Math.min(...row);
  const s2 = sum * sum;
  const w2 = length * length;
  return Math.max((w2 * max) / s2, s2 / (w2 * min));
}

/**
 * Lay `items` (any order; zero/negative values are dropped) into `bounds`.
 * Areas are proportional to `value(item)`; `padding` insets every tile.
 */
export function squarify<T>(
  items: readonly T[],
  value: (item: T) => number,
  bounds: Rect,
  padding = 1,
): LayoutItem<T>[] {
  const positive = items
    .map((item) => ({ item, v: value(item) }))
    .filter((e) => Number.isFinite(e.v) && e.v > 0)
    .sort((a, b) => b.v - a.v);
  const total = positive.reduce((a, e) => a + e.v, 0);
  const out: LayoutItem<T>[] = [];
  if (total <= 0 || bounds.width <= 0 || bounds.height <= 0) return out;

  const area = bounds.width * bounds.height;
  const scaled = positive.map((e) => ({ item: e.item, a: (e.v / total) * area }));

  let x = bounds.x;
  let y = bounds.y;
  let w = bounds.width;
  let h = bounds.height;
  let row: { item: T; a: number }[] = [];
  let i = 0;

  const layoutRow = () => {
    const sum = row.reduce((s, e) => s + e.a, 0);
    const horizontal = w >= h; // row stacks along the shorter side
    if (horizontal) {
      const rowWidth = h > 0 ? sum / h : 0;
      let cy = y;
      for (const e of row) {
        const rh = rowWidth > 0 ? e.a / rowWidth : 0;
        out.push({ item: e.item, rect: inset({ x, y: cy, width: rowWidth, height: rh }, padding) });
        cy += rh;
      }
      x += rowWidth;
      w -= rowWidth;
    } else {
      const rowHeight = w > 0 ? sum / w : 0;
      let cx = x;
      for (const e of row) {
        const rw = rowHeight > 0 ? e.a / rowHeight : 0;
        out.push({
          item: e.item,
          rect: inset({ x: cx, y, width: rw, height: rowHeight }, padding),
        });
        cx += rw;
      }
      y += rowHeight;
      h -= rowHeight;
    }
    row = [];
  };

  while (i < scaled.length) {
    const e = scaled[i]!;
    const side = Math.min(w, h);
    const areas = row.map((r) => r.a);
    if (row.length === 0 || worst([...areas, e.a], side) <= worst(areas, side)) {
      row.push(e);
      i += 1;
    } else {
      layoutRow();
    }
    if (w <= 0 || h <= 0) break;
  }
  if (row.length > 0) layoutRow();
  return out;
}

function inset(rect: Rect, padding: number): Rect {
  const p = Math.min(padding, rect.width / 2, rect.height / 2);
  return {
    x: rect.x + p,
    y: rect.y + p,
    width: Math.max(0, rect.width - 2 * p),
    height: Math.max(0, rect.height - 2 * p),
  };
}
