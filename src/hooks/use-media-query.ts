import { useSyncExternalStore } from "react";

/** Layout breakpoints (UX_SPEC.md §3). Keep in sync with Tailwind usage. */
export const BREAKPOINTS = {
  /** ≥1200px: standard desktop tier (UX_SPEC.md §3) — expanded sidebar by default. */
  standard: "(min-width: 1200px)",
  /** ≥1600px: AI panel docks inline instead of a slide-over. */
  large: "(min-width: 1600px)",
} as const;

function subscribe(query: string, onChange: () => void): () => void {
  const mql = window.matchMedia(query);
  mql.addEventListener("change", onChange);
  return () => mql.removeEventListener("change", onChange);
}

/** Reactive `window.matchMedia`. Safe under SSR/jsdom (falls back to false). */
export function useMediaQuery(query: string): boolean {
  return useSyncExternalStore(
    (onChange) => subscribe(query, onChange),
    () => window.matchMedia(query).matches,
    () => false,
  );
}
