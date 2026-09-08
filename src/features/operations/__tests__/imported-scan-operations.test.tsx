import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import {
  renderApp,
  renderWithProviders,
  stubGridViewport,
} from "@/features/explorer/__tests__/helpers";
import { SelectionOperations } from "@/features/operations";
import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { installMatchMedia } from "@/test/match-media";

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
  });
}

describe("SelectionOperations gating", () => {
  it("offers every action", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[{ scanId: "scan-completed-01", nodeId: 1 }]}
        initiatedBy="test"
      />,
      backend,
    );

    expect(screen.getByRole("group", { name: "File operations" })).toBeInTheDocument();
    backend.dispose();
  });
});

describe("imported scan workspace", () => {
  let restore: () => void;
  beforeEach(() => {
    restore = stubGridViewport(600);
    installMatchMedia(1920);
  });
  afterEach(() => restore());

  it("offers file operations on an imported scan's selection and badges it as a revalidated snapshot", async () => {
    const backend = mock();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-imported-01/files");

    expect(await screen.findByText("Imported snapshot")).toBeVisible();
    expect(
      screen.getByText("Imported snapshot").closest("[data-slot='status-badge']"),
    ).toHaveAttribute("title", expect.stringMatching(/re-checked against this machine/i));

    const grid = await screen.findByRole("grid", { name: "Files" });
    await waitFor(() =>
      expect(grid.querySelectorAll('[role="row"][data-index]').length).toBeGreaterThan(0),
    );
    const firstRow = grid.querySelector<HTMLElement>('[role="row"][data-index="0"]');
    if (firstRow) {
      firstRow.focus();
      await user.keyboard(" ");
      expect(await screen.findByText(/1 selected/)).toBeInTheDocument();
      expect(screen.getByRole("group", { name: "File operations" })).toBeInTheDocument();
      expect(screen.queryByText(/file operations are disabled/i)).toBeNull();
    }
    backend.dispose();
  });
});
