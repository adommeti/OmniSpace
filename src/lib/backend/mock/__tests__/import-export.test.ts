import { describe, expect, it } from "vitest";

import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import { MockImportExportEngine } from "@/lib/backend/mock/importExport";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { AppErrorException } from "@/lib/tauri";
import type { AppError, ReportScope, ScanSummary } from "@/lib/tauri";

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
  });
}

/** Awaits a promise expected to reject with an `AppErrorException` and
 * returns its typed `AppError`, so each test can assert on code/category/
 * message the way the Rust twin asserts on `err.code`. */
async function rejection(p: Promise<unknown>): Promise<AppError> {
  try {
    await p;
  } catch (e) {
    if (e instanceof AppErrorException) return e.error;
    throw e;
  }
  throw new Error("expected a rejection");
}

function reportScope(overrides: Partial<ReportScope> = {}): ReportScope {
  return {
    scanId: "nope",
    dataset: "files",
    filter: {},
    sort: { key: "logicalSize", direction: "desc" },
    sizeMode: "logical",
    scopeLabel: null,
    filterLabels: [],
    nowMs: MOCK_NOW.getTime(),
    staleAfterDays: 30,
    ...overrides,
  };
}

describe("import/export error codes mirror the Rust service", () => {
  // Twin: src-tauri/src/import_export/package.rs
  // exporting_an_uncatalogued_scan_is_rejected
  it("exporting an uncatalogued scan's package is refused with the Rust code and message", async () => {
    const backend = mock();
    const err = await rejection(backend.exportScan({ scanId: "nope", includeSummary: true }));
    expect(err).toEqual({
      code: "SCAN_NOT_FOUND",
      category: "validation",
      message: "No scan with this id is catalogued",
      retryable: false,
    });
    backend.dispose();
  });

  // Twin: src-tauri/src/commands/import_export.rs scan_display_name, used by
  // export_csv/export_xlsx before a report is ever built.
  it("exporting a report for an uncatalogued scan is refused with the Rust code and message", async () => {
    const backend = mock();
    const err = await rejection(backend.exportCsv({ scope: reportScope() }));
    expect(err).toEqual({
      code: "SCAN_NOT_FOUND",
      category: "validation",
      message: "No scan with this id is catalogued",
      retryable: false,
    });
    backend.dispose();
  });

  // Twin: src-tauri/src/commands/import_export.rs
  // a_dragged_in_path_without_the_omniscan_extension_is_rejected
  it("a source without the .omniscan extension is refused", async () => {
    const backend = mock();
    const err = await rejection(backend.importScan("C:\\pkgs\\x.zip"));
    expect(err).toEqual({
      code: "IMPORT_SOURCE_WRONG_EXTENSION",
      category: "import",
      message: "OmniSpace only imports .omniscan files",
      retryable: false,
    });
    backend.dispose();
  });

  // Twin: src-tauri/src/commands/import_export.rs
  // a_dragged_in_path_that_does_not_exist_is_rejected. Wrong extension AND
  // missing -> NOT_FOUND wins, matching Rust's is_file() check preceding the
  // extension check.
  it("a source that does not exist is refused before the extension is checked", async () => {
    const backend = mock();
    const err = await rejection(backend.importScan("C:\\pkgs\\missing.zip"));
    expect(err).toEqual({
      code: "IMPORT_SOURCE_NOT_FOUND",
      category: "import",
      message: "That file could not be found",
      retryable: false,
    });
    backend.dispose();
  });

  // Twin: src-tauri/tests/import_export.rs a_failed_import_leaves_nothing_installed_or_staged
  it("a corrupt package is refused with a real Rust code", async () => {
    const backend = mock();
    const err = await rejection(backend.importScan("C:\\pkgs\\corrupt.omniscan"));
    expect(err).toEqual({
      code: "IMPORT_CHECKSUM_MISMATCH",
      category: "import",
      message: "This package failed checksum verification and may be corrupt or tampered with",
      retryable: false,
    });
    backend.dispose();
  });

  it("a dismissed picker resolves to null", async () => {
    const backend = mock();
    await expect(backend.importScan(null)).resolves.toBeNull();
    backend.dispose();
  });
});

/** A single-scan stub source so the sanitiser can be driven with a display
 * name the seeded backend's fixtures cannot carry. */
function engineWithScanNamed(displayName: string): MockImportExportEngine {
  const scan: ScanSummary = {
    scanId: "scan-1",
    displayName,
    displayPath: "D:\\Data",
    targetKind: "localFolder",
    state: "completed",
    source: "local",
    profile: "standard",
    startedAt: MOCK_NOW.toISOString(),
    completedAt: MOCK_NOW.toISOString(),
    fileCount: 10,
    folderCount: 2,
    logicalBytes: 1_000,
    allocatedBytes: null,
    errorCount: 0,
  };
  return new MockImportExportEngine(
    {
      getScan: (id) => (id === scan.scanId ? scan : undefined),
      installImportedScan: () => undefined,
    },
    () => MOCK_NOW,
  );
}

const fileNameOf = (path: string) => path.split("\\").pop();

describe("export filename sanitiser", () => {
  // Twin: src-tauri/src/commands/import_export.rs
  // default_filenames_sanitise_untrusted_display_names (first pinned value)
  it("collapses path separators and slashes without collapsing runs", () => {
    const engine = engineWithScanNamed("Report Q1 / 2026\\notes");
    const outcome = engine.exportScan({ scanId: "scan-1", includeSummary: true });
    expect(fileNameOf(outcome.path)).toBe("Report Q1 _ 2026_notes.omniscan");
  });

  it("replaces every disallowed character, one underscore per character", () => {
    const engine = engineWithScanNamed("Photos (Q1).final");
    const outcome = engine.exportScan({ scanId: "scan-1", includeSummary: true });
    expect(fileNameOf(outcome.path)).toBe("Photos _Q1__final.omniscan");
  });

  it("does not collapse a run of disallowed characters into one underscore", () => {
    const engine = engineWithScanNamed("a//b");
    const outcome = engine.exportScan({ scanId: "scan-1", includeSummary: true });
    expect(fileNameOf(outcome.path)).toBe("a__b.omniscan");
  });

  it("falls back to 'scan' for a blank or whitespace-only name", () => {
    expect(
      fileNameOf(
        engineWithScanNamed("   ").exportScan({ scanId: "scan-1", includeSummary: true }).path,
      ),
    ).toBe("scan.omniscan");

    // Twin: default_filenames_sanitise_untrusted_display_names (second
    // pinned value) -- the report path via exportCsv/"owners".
    const engine = engineWithScanNamed("");
    const outcome = engine.exportCsv({
      scope: {
        scanId: "scan-1",
        dataset: "owners",
        filter: {},
        sort: { key: "logicalSize", direction: "desc" },
        sizeMode: "logical",
        scopeLabel: null,
        filterLabels: [],
        nowMs: MOCK_NOW.getTime(),
        staleAfterDays: 30,
      },
    });
    expect(fileNameOf(outcome.path)).toBe("scan-owners.csv");
  });

  it("keeps Unicode letters but replaces punctuation like an en dash", () => {
    const engine = engineWithScanNamed("Résumé 2026 \u2013 draft");
    const outcome = engine.exportScan({ scanId: "scan-1", includeSummary: true });
    expect(fileNameOf(outcome.path)).toBe("Résumé 2026 _ draft.omniscan");
  });
});
