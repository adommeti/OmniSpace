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
  it("shows an explanation instead of actions when disabledReason is set", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[{ scanId: "scan-imported-01", nodeId: 1 }]}
        initiatedBy="test"
        disabledReason="it's an offline snapshot"
      />,
      backend,
    );

    expect(screen.queryByRole("group", { name: "File operations" })).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent(/offline snapshot/i);
    backend.dispose();
  });

  it("offers every action when there is no disabledReason", () => {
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

  it("badges an imported scan as an offline snapshot and disables file operations on its selection", async () => {
    const backend = mock();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-imported-01/files");

    expect(await screen.findByText("Imported snapshot")).toBeVisible();

    const grid = await screen.findByRole("grid", { name: "Files" });
    await waitFor(() =>
      expect(grid.querySelectorAll('[role="row"][data-index]').length).toBeGreaterThan(0),
    );
    const firstRow = grid.querySelector<HTMLElement>('[role="row"][data-index="0"]');
    if (firstRow) {
      firstRow.focus();
      await user.keyboard(" ");
      expect(await screen.findByText(/1 selected/)).toBeInTheDocument();
      expect(screen.queryByRole("group", { name: "File operations" })).toBeNull();
      expect(screen.getByText(/file operations are disabled/i)).toBeInTheDocument();
      expect(screen.getByText(/revalidated against this machine/i)).toBeInTheDocument();
    }
    backend.dispose();
  });
});
