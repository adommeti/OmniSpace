import type {
  ExportOutcome,
  ExportReportRequest,
  ExportScanRequest,
  ImportExportProgress,
  ImportOutcome,
  JobKind,
  ScanSummary,
} from "@/lib/tauri";

/** What the mock needs from the scan side to resolve a request. */
export interface MockImportExportSource {
  getScan(scanId: string): ScanSummary | undefined;
  /** Registers a freshly "installed" imported scan; never touches a real file. */
  installImportedScan(summary: ScanSummary): void;
}

const DATASET_SUFFIX: Record<string, string> = {
  files: "files",
  extensions: "extensions",
  ages: "ages",
  owners: "owners",
  errors: "errors",
};

function basename(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

/**
 * In-memory stand-in for the Rust `import_export` service. It models the
 * *shape* of the flow (a native dialog that can be dismissed, validation of
 * hostile input, install-on-import, bounded progress events) so the UI can be
 * built and tested without a real filesystem or ZIP writer.
 */
export class MockImportExportEngine {
  private readonly listeners = new Set<(event: ImportExportProgress) => void>();
  private counter = 0;

  constructor(
    private readonly source: MockImportExportSource,
    private readonly now: () => Date,
  ) {}

  onEvent(listener: (event: ImportExportProgress) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  dispose(): void {
    this.listeners.clear();
  }

  exportScan(request: ExportScanRequest): ExportOutcome {
    const scan = this.source.getScan(request.scanId);
    if (!scan) throw new Error("SCAN_NOT_FOUND");
    const jobId = this.job("exportPackage");
    const fileName = `${sanitizeFileName(scan.displayName)}.omniscan`;
    const bytes = Math.max(4_096, Math.round(scan.logicalBytes / 5_000) + scan.fileCount * 24);
    this.progress(jobId, "exportPackage", "preparing", 0, bytes);
    this.progress(jobId, "exportPackage", "writing", bytes, bytes);
    this.progress(jobId, "exportPackage", "done", bytes, bytes);
    return { path: `C:\\Users\\mock\\Downloads\\${fileName}`, bytes };
  }

  importScan(sourcePath: string | null): ImportOutcome | null {
    if (sourcePath === null) return null; // native dialog dismissed
    const lower = sourcePath.toLowerCase();
    // Mirrors `resolve_import_source` in
    // src-tauri/src/commands/import_export.rs: existence first, extension
    // second, then the package validators.
    if (basename(sourcePath).toLowerCase().includes("missing")) {
      throw new Error("IMPORT_SOURCE_NOT_FOUND");
    }
    if (!lower.endsWith(".omniscan")) throw new Error("IMPORT_SOURCE_WRONG_EXTENSION");
    const jobId = this.job("importPackage");
    this.progress(jobId, "importPackage", "preparing", 0, 0);
    this.progress(jobId, "importPackage", "validating", 0, 0);
    if (lower.includes("corrupt") || lower.includes("hostile") || lower.includes("malicious")) {
      this.progress(jobId, "importPackage", "failed", 0, 0);
      throw new Error("IMPORT_CHECKSUM_MISMATCH");
    }
    this.progress(jobId, "importPackage", "installing", 1, 1);
    const name = basename(sourcePath).replace(/\.omniscan$/i, "");
    this.counter += 1;
    const scanId = `scan-imported-${this.now().getTime().toString(36)}-${this.counter}`;
    const fileCount = 40_000 + (hashOf(sourcePath) % 200_000);
    const folderCount = Math.round(fileCount / 40);
    const logicalBytes = fileCount * 850_000;
    const summary: ScanSummary = {
      scanId,
      displayName: `Imported: ${name}`,
      displayPath: `\\\\imported\\${name}`,
      targetKind: "uncPath",
      state: "completed",
      source: "imported",
      profile: "standard",
      startedAt: this.now().toISOString(),
      completedAt: this.now().toISOString(),
      fileCount,
      folderCount,
      logicalBytes,
      allocatedBytes: Math.round(logicalBytes * 1.02),
      errorCount: 0,
    };
    this.source.installImportedScan(summary);
    this.progress(jobId, "importPackage", "done", 1, 1);
    return {
      scanId,
      displayName: summary.displayName,
      sourcePackage: sourcePath,
      originalScanId: `orig-${hashOf(sourcePath).toString(36)}`,
      exportedAt: summary.startedAt,
      rootDisplayPath: summary.displayPath,
      fileCount,
      logicalBytes,
      partial: false,
    };
  }

  exportCsv(request: ExportReportRequest): ExportOutcome {
    return this.exportReport(request, "csv");
  }

  exportXlsx(request: ExportReportRequest): ExportOutcome {
    return this.exportReport(request, "xlsx");
  }

  cancelImportExport(_jobId: string): void {
    // The mock resolves every job synchronously before a caller could ever
    // observe it running, so there is nothing in flight to cancel.
  }

  private exportReport(request: ExportReportRequest, extension: "csv" | "xlsx"): ExportOutcome {
    const scan = this.source.getScan(request.scope.scanId);
    if (!scan) throw new Error("SCAN_NOT_FOUND");
    const jobId = this.job("exportReport");
    const dataset = DATASET_SUFFIX[request.scope.dataset] ?? request.scope.dataset;
    const fileName = `${sanitizeFileName(scan.displayName)}-${dataset}.${extension}`;
    const bytes = 8_192 + scan.fileCount * (extension === "xlsx" ? 96 : 64);
    this.progress(jobId, "exportReport", "preparing", 0, bytes);
    this.progress(jobId, "exportReport", "writing", bytes, bytes);
    this.progress(jobId, "exportReport", "done", bytes, bytes);
    return { path: `C:\\Users\\mock\\Downloads\\${fileName}`, bytes };
  }

  private job(kind: JobKind): string {
    this.counter += 1;
    return `${kind}-${this.now().getTime().toString(36)}-${this.counter}`;
  }

  private progress(
    jobId: string,
    kind: JobKind,
    phase: ImportExportProgress["phase"],
    processed: number,
    total: number,
  ): void {
    const event: ImportExportProgress = { jobId, kind, phase, processed, total, bytes: processed };
    for (const listener of this.listeners) listener(event);
  }
}

/**
 * Byte-for-byte twin of `sanitize_filename` in
 * src-tauri/src/commands/import_export.rs: every char that is not
 * alphanumeric (Rust `char::is_alphanumeric` = Alphabetic | Nd | Nl | No),
 * space, `-` or `_` becomes one `_`; no run collapsing; trim; "scan" fallback.
 */
function sanitizeFileName(name: string): string {
  return name.replace(/[^\p{Alphabetic}\p{N} _-]/gu, "_").trim() || "scan";
}

function hashOf(input: string): number {
  let h = 2_166_136_261;
  for (let i = 0; i < input.length; i += 1) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16_777_619) >>> 0;
  }
  return h >>> 0;
}
