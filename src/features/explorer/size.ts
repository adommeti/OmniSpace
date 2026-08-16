import { formatBytes } from "@/lib/formatting/bytes";
import type { NodeEntry, ScopeSummary } from "@/lib/tauri";

import type { SizeMode } from "./workspace-state";

/**
 * A byte figure in the selected mode. Allocated size is never substituted by
 * logical size (ARCHITECTURE.md §13): when it is unknown for some files the
 * known part is returned with `exact: false`; when it is unknown for every
 * file the value is `null` ("Unavailable").
 */
export interface SizeFigure {
  value: number | null;
  exact: boolean;
}

interface Rollup {
  logicalBytes: number;
  allocatedBytesKnown: number;
  allocatedUnknownCount: number;
  fileCount?: number;
}

export function rollupSize(rollup: Rollup, mode: SizeMode): SizeFigure {
  if (mode === "logical") return { value: rollup.logicalBytes, exact: true };
  const unknown = rollup.allocatedUnknownCount;
  if (unknown === 0) return { value: rollup.allocatedBytesKnown, exact: true };
  const files = rollup.fileCount;
  if (files !== undefined && files > 0 && unknown >= files && rollup.allocatedBytesKnown === 0) {
    return { value: null, exact: false };
  }
  return { value: rollup.allocatedBytesKnown, exact: false };
}

/**
 * Directory rollups exist only once the scan finalized its aggregates; until
 * then a directory's size is genuinely unknown (`pending`), never 0.
 */
export function entrySize(entry: NodeEntry, mode: SizeMode): SizeFigure & { pending?: boolean } {
  if (entry.stats) return rollupSize(entry.stats, mode);
  if (entry.node.objectType === "directory") return { value: null, exact: false, pending: true };
  if (mode === "logical") return { value: entry.node.logicalSize, exact: true };
  return { value: entry.node.allocatedSize, exact: entry.node.allocatedSize !== null };
}

export function summarySize(summary: ScopeSummary, mode: SizeMode): SizeFigure {
  return rollupSize(summary, mode);
}

/** "1.2 GiB", "≥ 1.2 GiB" (partially known), "Pending" (rollup not computed yet) or "Unavailable". */
export function formatSize(figure: SizeFigure & { pending?: boolean }, fractionDigits = 1): string {
  if (figure.pending) return "Pending";
  if (figure.value === null) return "Unavailable";
  const text = formatBytes(figure.value, fractionDigits);
  return figure.exact ? text : `≥ ${text}`;
}

/** Numeric value for bars/treemaps (unknown counts as 0, never as logical). */
export function sizeValue(figure: SizeFigure): number {
  return figure.value ?? 0;
}

export const SIZE_MODE_LABELS: Record<SizeMode, string> = {
  logical: "Logical",
  allocated: "Allocated",
};
