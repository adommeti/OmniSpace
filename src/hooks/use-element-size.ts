import { useLayoutEffect, useState, type RefObject } from "react";

export interface ElementSize {
  width: number;
  height: number;
}

/**
 * Tracks an element's content box via ResizeObserver. Falls back to
 * `fallback` when the element has no layout yet (jsdom, hidden tabs).
 */
export function useElementSize<T extends HTMLElement>(
  ref: RefObject<T | null>,
  fallback: ElementSize = { width: 800, height: 480 },
): ElementSize {
  const [size, setSize] = useState<ElementSize>(fallback);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const apply = () => {
      const rect = el.getBoundingClientRect();
      const width = Math.round(rect.width);
      const height = Math.round(rect.height);
      if (width > 0 && height > 0) {
        setSize((prev) =>
          prev.width === width && prev.height === height ? prev : { width, height },
        );
      }
    };
    apply();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(apply);
    observer.observe(el);
    return () => observer.disconnect();
  }, [ref]);
  return size;
}
