import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";

import { renderWithProviders } from "@/features/explorer/__tests__/helpers";
import { DEFAULT_WORKSPACE_STATE, type WorkspaceState } from "@/features/explorer";
import { ExportScanMenu, ImportScanDialog } from "@/features/import-export";
import { MOCK_NOW, createMockBackend, createSeedScans } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { AppErrorException } from "@/lib/tauri";
import type { ExportReportRequest, ImportOutcome } from "@/lib/tauri";

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
  });
}

const SCAN = createSeedScans(MOCK_NOW).find((s) => s.scanId === "scan-completed-01")!;

const OUTCOME: ImportOutcome = {
  scanId: "scan-new",
  displayName: "Imported: Finance Q2",
  sourcePackage: "C:\\Users\\me\\Downloads\\finance.omniscan",
  originalScanId: "orig-abc",
  exportedAt: MOCK_NOW.toISOString(),
  rootDisplayPath: "\\\\fs03.corp.example\\finance",
  fileCount: 42,
  logicalBytes: 1_048_576,
  partial: false,
};

describe("ImportScanDialog", () => {
  it("treats a dismissed native dialog as a no-op, not an error", async () => {
    // The default mock resolves importScan(null) to null, mirroring a
    // dismissed native picker.
    const backend = mock();
    const user = userEvent.setup();
    renderWithProviders(<ImportScanDialog open onOpenChange={() => undefined} />, backend);

    await user.click(screen.getByRole("button", { name: /choose a \.omniscan file/i }));
    await waitFor(() => expect(screen.queryByText(/validating package/i)).toBeNull());
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByText(/^imported:/i)).toBeNull();
    backend.dispose();
  });

  it("shows a loading state, then the package version and source metadata on success", async () => {
    const backend = mock();
    let resolve!: (value: ImportOutcome | null) => void;
    backend.importScan = vi.fn(
      () =>
        new Promise<ImportOutcome | null>((r) => {
          resolve = r;
        }),
    );
    const user = userEvent.setup();
    renderWithProviders(<ImportScanDialog open onOpenChange={() => undefined} />, backend);

    await user.click(screen.getByRole("button", { name: /choose a \.omniscan file/i }));
    expect(await screen.findByText(/validating package/i)).toBeVisible();

    resolve(OUTCOME);
    expect(await screen.findByText("Imported: Finance Q2")).toBeVisible();
    expect(screen.getByText(OUTCOME.rootDisplayPath)).toBeVisible();
    expect(screen.getByText(/42 files/)).toBeVisible();
    backend.dispose();
  });

  it("renders the backend's typed rejection message for a corrupt or tampered package", async () => {
    const backend = mock();
    backend.importScan = vi.fn().mockRejectedValue(
      new AppErrorException({
        code: "IMPORT_CHECKSUM_MISMATCH",
        category: "import",
        message: "This package failed checksum verification and may be corrupt or tampered with",
        retryable: false,
      }),
    );
    const user = userEvent.setup();
    renderWithProviders(<ImportScanDialog open onOpenChange={() => undefined} />, backend);

    await user.click(screen.getByRole("button", { name: /choose a \.omniscan file/i }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/checksum verification/i);
    backend.dispose();
  });

  it("imports the first dropped .omniscan path and shows the outcome", async () => {
    const backend = mock();
    backend.importScan = vi.fn().mockResolvedValue(OUTCOME);
    renderWithProviders(<ImportScanDialog open onOpenChange={() => undefined} />, backend);

    act(() => {
      backend.simulateFileDrop(["C:\\Users\\me\\notes.txt", "C:\\Users\\me\\finance.OMNISCAN"]);
    });

    expect(await screen.findByText("Imported: Finance Q2")).toBeVisible();
    expect(backend.importScan).toHaveBeenCalledTimes(1);
    expect(backend.importScan).toHaveBeenCalledWith("C:\\Users\\me\\finance.OMNISCAN");
    backend.dispose();
  });

  it("rejects a drop with no .omniscan file in the dialog's alert and never calls the backend", async () => {
    const backend = mock();
    backend.importScan = vi.fn();
    renderWithProviders(<ImportScanDialog open onOpenChange={() => undefined} />, backend);

    act(() => {
      backend.simulateFileDrop(["C:\\x\\archive.zip"]);
    });

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "OmniSpace only imports .omniscan files",
    );
    expect(backend.importScan).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /choose a \.omniscan file/i })).toBeVisible();
    backend.dispose();
  });

  it("ignores drops while a package is already validating", async () => {
    const backend = mock();
    let resolve!: (value: ImportOutcome | null) => void;
    backend.importScan = vi.fn(
      () =>
        new Promise<ImportOutcome | null>((r) => {
          resolve = r;
        }),
    );
    const user = userEvent.setup();
    renderWithProviders(<ImportScanDialog open onOpenChange={() => undefined} />, backend);

    await user.click(screen.getByRole("button", { name: /choose a \.omniscan file/i }));
    expect(await screen.findByText(/validating package/i)).toBeVisible();

    act(() => {
      backend.simulateFileDrop(["C:\\x\\b.omniscan"]);
    });

    expect(backend.importScan).toHaveBeenCalledTimes(1);
    resolve(OUTCOME);
    expect(await screen.findByText("Imported: Finance Q2")).toBeVisible();
    backend.dispose();
  });

  it("stops listening for drops when the dialog is closed", async () => {
    const backend = mock();
    const unsubscribe = vi.fn();
    backend.onFileDrop = vi.fn(() => unsubscribe);

    function Wrapper() {
      const [open, setOpen] = useState(true);
      return (
        <>
          <button type="button" onClick={() => setOpen(false)}>
            close
          </button>
          <ImportScanDialog open={open} onOpenChange={setOpen} />
        </>
      );
    }

    renderWithProviders(<Wrapper />, backend);
    expect(backend.onFileDrop).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("button", { name: "close", hidden: true }));
    expect(unsubscribe).toHaveBeenCalled();
    backend.dispose();
  });
});

describe("ExportScanMenu", () => {
  it("discloses that snapshots and reports never carry file contents", async () => {
    const backend = mock();
    const user = userEvent.setup();
    renderWithProviders(
      <ExportScanMenu scan={SCAN} view="files" state={DEFAULT_WORKSPACE_STATE} />,
      backend,
    );

    await user.click(screen.getByRole("button", { name: /^export$/i }));
    expect(await screen.findByText(/never file contents/i)).toBeVisible();
    backend.dispose();
  });

  it("builds a ReportScope from the live filter, scope and size mode", async () => {
    const backend = mock();
    let captured: ExportReportRequest | undefined;
    backend.exportCsv = vi.fn((request: ExportReportRequest) => {
      captured = request;
      return Promise.resolve({ path: "C:\\out\\view.csv", bytes: 512 });
    });
    const state: WorkspaceState = {
      ...DEFAULT_WORKSPACE_STATE,
      view: "files",
      scopeId: 42,
      sizeMode: "allocated",
      filter: { extensions: ["jpg", "mp4"], minLogicalSize: 1_048_576 },
    };
    const user = userEvent.setup();
    renderWithProviders(<ExportScanMenu scan={SCAN} view={state.view} state={state} />, backend);

    await user.click(screen.getByRole("button", { name: /^export$/i }));
    await user.click(screen.getByRole("button", { name: /current view \(csv\)/i }));

    await waitFor(() => expect(captured).toBeDefined());
    expect(captured!.scope.scanId).toBe(SCAN.scanId);
    expect(captured!.scope.dataset).toBe("files");
    expect(captured!.scope.sizeMode).toBe("allocated");
    expect(captured!.scope.filter.scope).toBe(42);
    expect(captured!.scope.filter.extensions).toEqual(["jpg", "mp4"]);
    expect(captured!.scope.filter.minLogicalSize).toBe(1_048_576);
    expect(captured!.scope.filterLabels.some((l) => l.includes("extension"))).toBe(true);
    expect(await screen.findByText("C:\\out\\view.csv")).toBeVisible();
    backend.dispose();
  });

  it("treats a dismissed save dialog as a no-op", async () => {
    const backend = mock();
    backend.exportCsv = vi.fn().mockResolvedValue(null);
    const user = userEvent.setup();
    renderWithProviders(
      <ExportScanMenu scan={SCAN} view="files" state={DEFAULT_WORKSPACE_STATE} />,
      backend,
    );

    await user.click(screen.getByRole("button", { name: /^export$/i }));
    await user.click(screen.getByRole("button", { name: /current view \(csv\)/i }));

    await waitFor(() => expect(backend.exportCsv).toHaveBeenCalled());
    expect(screen.queryByText(/export complete/i)).toBeNull();
    backend.dispose();
  });

  it("starts a second export from Preparing, never from the previous job's Done", async () => {
    const backend = mock();
    // Second job never emits or resolves, so the pre-first-event window stays open.
    backend.exportXlsx = vi.fn(() => new Promise<never>(() => undefined));
    const user = userEvent.setup();
    renderWithProviders(
      <ExportScanMenu scan={SCAN} view="files" state={DEFAULT_WORKSPACE_STATE} />,
      backend,
    );

    // Job 1: the real mock emits preparing/writing/done (kind exportReport) and resolves.
    await user.click(screen.getByRole("button", { name: /^export$/i }));
    await user.click(screen.getByRole("button", { name: /current view \(csv\)/i }));
    expect(await screen.findByText(/export complete/i)).toBeVisible();
    // The outcome panel replaces the options, so a second export means close and reopen;
    // the hook state lives in ExportScanMenu, which stays mounted across that. There are
    // two elements named "Close" (the dialog's own X, and the footer button) -- the
    // footer one is the last in DOM order.
    const closeButtons = screen.getAllByRole("button", { name: "Close" });
    await user.click(closeButtons[closeButtons.length - 1]!);
    await user.click(screen.getByRole("button", { name: /^export$/i }));

    // Job 2, same JobKind (exportReport): no event has arrived yet.
    await user.click(await screen.findByRole("button", { name: /analysis workbook \(xlsx\)/i }));
    await waitFor(() => expect(backend.exportXlsx).toHaveBeenCalled());
    expect(screen.getByText(/preparing/i)).toBeVisible();
    expect(screen.queryByText(/^done$/i)).toBeNull();
    expect(screen.queryByRole("button", { name: /stop/i })).toBeNull();
    backend.dispose();
  });
});
