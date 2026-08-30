import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { renderWithProviders } from "@/features/explorer/__tests__/helpers";
import { SelectionOperations } from "@/features/operations";
import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
  });
}

describe("selection action bar", () => {
  it("renders nothing for an empty selection", () => {
    const backend = mock();
    renderWithProviders(<SelectionOperations items={[]} initiatedBy="test" />, backend);
    expect(screen.queryByRole("region", { name: "Selection actions" })).toBeNull();
    backend.dispose();
  });

  it("is a labelled region with the summary, Clear and the operation group", async () => {
    const backend = mock();
    const user = userEvent.setup();
    const onClear = vi.fn();
    renderWithProviders(
      <SelectionOperations
        items={[
          { scanId: "scan-completed-01", nodeId: 1 },
          { scanId: "scan-completed-01", nodeId: 2 },
          { scanId: "scan-completed-01", nodeId: 3 },
        ]}
        initiatedBy="test"
        selectedBytes={3 * 1024 * 1024}
        groupCount={2}
        onClear={onClear}
      />,
      backend,
    );

    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("3 selected across 2 groups · 3.0 MiB")).toBeVisible();
    expect(within(bar).getByRole("group", { name: "File operations" })).toBeInTheDocument();

    // First appearance is announced through a live region that starts empty.
    expect(await within(bar).findByRole("status")).toHaveTextContent("Selection actions available");

    await user.click(within(bar).getByRole("button", { name: /clear/i }));
    expect(onClear).toHaveBeenCalledTimes(1);
    backend.dispose();
  });

  it("omits the groups clause and the size when it has neither", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[{ scanId: "scan-completed-01", nodeId: 1 }]}
        initiatedBy="test"
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("1 selected")).toBeVisible();
    expect(within(bar).queryByRole("button", { name: /clear/i })).toBeNull();
    backend.dispose();
  });

  it("keeps the summary but swaps the actions for the explanation when blocked", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[{ scanId: "scan-imported-01", nodeId: 1 }]}
        initiatedBy="test"
        disabledReason="it's an offline snapshot"
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("1 selected")).toBeVisible();
    expect(within(bar).queryByRole("group", { name: "File operations" })).toBeNull();
    expect(within(bar).getAllByRole("status")).toHaveLength(1);
    expect(within(bar).getByRole("status")).toHaveTextContent(/offline snapshot/i);
    backend.dispose();
  });
});
