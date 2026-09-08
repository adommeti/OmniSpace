import { describe, expect, it } from "vitest";

import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { AppErrorException } from "@/lib/tauri";
import type { AppError, ReportScope } from "@/lib/tauri";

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
