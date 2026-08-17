/**
 * Scan import/export DTOs (Phase 11). Mirror `src-tauri/src/import_export/api.rs`.
 * All Rust structs serialise with `rename_all = "camelCase"`.
 *
 * The webview never supplies a filesystem destination: every export command
 * names a scan/report and the backend returns where it actually wrote the
 * file (`ExportOutcome.path`). See ADR-012 decision 7.
 */
import type { NodeFilter, SortSpec } from "./query";

/** Request for `export_scan`: a full `.omniscan` package for one scan. */
export interface ExportScanRequest {
  scanId: string;
  includeSummary: boolean;
}

/**
 * Result of a completed export. Commands that trigger a native "save" dialog
 * return `null` instead of this when the user dismisses the dialog — that is
 * a normal outcome, not an error.
 */
export interface ExportOutcome {
  /** Where the file actually landed. */
  path: string;
  bytes: number;
}

/** Result of a completed `.omniscan` import. */
export interface ImportOutcome {
  /** Freshly minted local id; never the source package's own `scanId`. */
  scanId: string;
  displayName: string;
  /** Path of the `.omniscan` file that was imported. */
  sourcePackage: string;
  /** `manifest.scanId` from the package — provenance only, never used as a path. */
  originalScanId: string;
  /** ISO-8601. */
  exportedAt: string;
  rootDisplayPath: string;
  fileCount: number;
  logicalBytes: number;
  /** The package's manifest state was not a completed scan state. */
  partial: boolean;
}

/** Rust `ReportDataset`: which query-service view a report export renders. */
export type ReportDataset = "files" | "extensions" | "ages" | "owners" | "errors";

/** Rust `SizeMode`. Mirrors `SizeMode` in `workspace-state.ts` (same values). */
export type ReportSizeMode = "logical" | "allocated";

/**
 * What a CSV/XLSX export renders: the same filter/sort/scope the workspace
 * grid already sends to `search_nodes`, so an exported "current view" is the
 * current view by construction (ADR-012 decision 8).
 */
export interface ReportScope {
  scanId: string;
  dataset: ReportDataset;
  filter: NodeFilter;
  sort: SortSpec;
  sizeMode: ReportSizeMode;
  /** Human-readable path of the current scope, for the disclosure block. */
  scopeLabel?: string | null;
  /** Human-readable active filters (e.g. "extension: jpg, mp4"), rendered by the export. */
  filterLabels: string[];
  /** Reference time (unix ms) supplied by the caller for determinism (age dataset). */
  nowMs: number;
  /** Staleness threshold in days (owners dataset). */
  staleAfterDays: number;
}

/** Request for `export_csv` / `export_xlsx`. */
export interface ExportReportRequest {
  scope: ReportScope;
}

/** Rust `JobKind`: which import/export operation a progress event belongs to. */
export type JobKind = "exportPackage" | "importPackage" | "exportReport";

/** Rust `JobPhase`. */
export type JobPhase =
  | "preparing"
  | "writing"
  | "validating"
  | "installing"
  | "finalizing"
  | "done"
  | "failed"
  | "cancelled";

export const ACTIVE_IMPORT_EXPORT_PHASES: ReadonlySet<JobPhase> = new Set([
  "preparing",
  "writing",
  "validating",
  "installing",
  "finalizing",
]);

export function isActiveImportExportPhase(phase: JobPhase): boolean {
  return ACTIVE_IMPORT_EXPORT_PHASES.has(phase);
}

/**
 * Payload of both `importExport://progress` (throttled) and
 * `importExport://state` (unthrottled, every phase transition) channels.
 */
export interface ImportExportProgress {
  jobId: string;
  kind: JobKind;
  phase: JobPhase;
  processed: number;
  total?: number | null;
  bytes: number;
}
