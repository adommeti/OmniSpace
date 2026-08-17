import type { WorkspaceView } from "@/app/routes";
import type { FilesFilter, WorkspaceState } from "@/features/explorer";
import { toNodeFilter } from "@/features/explorer";
import { formatBytes } from "@/lib/formatting/bytes";
import type { ReportDataset, ReportScope, ScanSummary } from "@/lib/tauri";

/**
 * Which report dataset a workspace view exports as. Overview and treemap have
 * no dedicated dataset; both fall back to the files rollup they are built on.
 */
const VIEW_TO_DATASET: Partial<Record<WorkspaceView, ReportDataset>> = {
  files: "files",
  extensions: "extensions",
  age: "ages",
  owners: "owners",
  errors: "errors",
};

export function datasetForView(view: WorkspaceView): ReportDataset {
  return VIEW_TO_DATASET[view] ?? "files";
}

/** Human-readable labels for the active filters, for the export's disclosure block. */
export function describeFilterLabels(filter: FilesFilter): string[] {
  const labels: string[] = [];
  if (filter.nameContains) labels.push(`name contains "${filter.nameContains}"`);
  if (filter.extensions?.length) {
    labels.push(`extension: ${filter.extensions.map((e) => e || "(none)").join(", ")}`);
  }
  if (filter.ownerSids?.length) labels.push(`owner: ${filter.ownerSids.join(", ")}`);
  if (filter.minLogicalSize !== undefined) {
    labels.push(`size ≥ ${formatBytes(filter.minLogicalSize)}`);
  }
  if (filter.maxLogicalSize !== undefined) {
    labels.push(`size ≤ ${formatBytes(filter.maxLogicalSize)}`);
  }
  if (filter.olderThanDays !== undefined) labels.push(`older than ${filter.olderThanDays} days`);
  if (filter.newerThanDays !== undefined) {
    labels.push(`modified within ${filter.newerThanDays} days`);
  }
  if (filter.objectTypes?.length) labels.push(`type: ${filter.objectTypes.join(", ")}`);
  if (filter.hasErrors !== undefined) {
    labels.push(filter.hasErrors ? "has scan errors" : "no scan errors");
  }
  return labels;
}

/**
 * Builds the exact `ReportScope` a CSV/XLSX export should render from the
 * live workspace: same filter, scope, sort and size mode the grid is showing
 * (ADR-012 decision 8 — the exported "current view" is the current view by
 * construction, not a second implementation of the filter semantics).
 */
export function buildReportScope(args: {
  scan: ScanSummary;
  view: WorkspaceView;
  state: WorkspaceState;
  nowMs: number;
}): ReportScope {
  const { scan, view, state, nowMs } = args;
  return {
    scanId: scan.scanId,
    dataset: datasetForView(view),
    filter: toNodeFilter(state.filter, state.scopeId, nowMs),
    sort: state.sort,
    sizeMode: state.sizeMode,
    scopeLabel: state.scopeId === null ? scan.displayPath : `${scan.displayPath} (current folder)`,
    filterLabels: describeFilterLabels(state.filter),
    nowMs,
    staleAfterDays: state.staleAfterDays,
  };
}
