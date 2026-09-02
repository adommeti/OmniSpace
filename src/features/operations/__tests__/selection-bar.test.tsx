import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactElement } from "react";
import { describe, expect, it, vi } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { renderWithProviders } from "@/features/explorer/__tests__/helpers";
import { SelectionOperations } from "@/features/operations";
import { BackendProvider, MOCK_NOW, createMockBackend, type OmniSpaceBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
  });
}

/**
 * Like `renderWithProviders`, but keeps the provider wrapper across a
 * `rerender` -- plain RTL `rerender` swaps in exactly the element it is
 * given, so a bare `<SelectionOperations />` on rerender would drop the
 * backend/query/theme context the first render had.
 */
function renderBar(ui: ReactElement, backend: OmniSpaceBackend) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const wrap = (inner: ReactElement) => (
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>{inner}</ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>
  );
  const result = render(wrap(ui));
  return { ...result, rerender: (inner: ReactElement) => result.rerender(wrap(inner)) };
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

  it("singularises a lone group", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[{ scanId: "scan-completed-01", nodeId: 1 }]}
        initiatedBy="test"
        groupCount={1}
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("1 selected across 1 group")).toBeVisible();
    backend.dispose();
  });

  it("shows the size without a groups clause when there is no groupCount -- the shape the explorer produces", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[
          { scanId: "scan-completed-01", nodeId: 1 },
          { scanId: "scan-completed-01", nodeId: 2 },
          { scanId: "scan-completed-01", nodeId: 3 },
        ]}
        initiatedBy="test"
        selectedBytes={3 * 1024 * 1024}
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("3 selected · 3.0 MiB")).toBeVisible();
    backend.dispose();
  });

  it("probes the platform capability once, not per first selected path", async () => {
    const backend = mock();
    const spy = vi.spyOn(backend, "getOperationCapabilities");
    const { rerender } = renderBar(
      <SelectionOperations
        items={[{ scanId: "scan-completed-01", nodeId: 1 }]}
        initiatedBy="test"
        contextPath="C:\\a.txt"
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    await within(bar).findByRole("button", { name: /recycle bin/i });

    rerender(
      <SelectionOperations
        items={[{ scanId: "scan-completed-01", nodeId: 1 }]}
        initiatedBy="test"
        contextPath="\\\\fs02.corp.example\\home$\\b.txt"
      />,
    );
    await within(bar).findByRole("button", { name: /recycle bin/i });

    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith(undefined);
    backend.dispose();
  });

  it("qualifies the size with sizeLabel when the caller gives one", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[
          { scanId: "scan-completed-01", nodeId: 1 },
          { scanId: "scan-completed-01", nodeId: 2 },
          { scanId: "scan-completed-01", nodeId: 3 },
        ]}
        initiatedBy="test"
        selectedBytes={3 * 1024 * 1024}
        sizeLabel="logical"
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("3 selected · 3.0 MiB logical")).toBeVisible();
    backend.dispose();
  });

  it("never shows the sizeLabel without a size", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations items={[]} initiatedBy="test" selectedCount={3} sizeLabel="logical" />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("3 selected")).toBeVisible();
    backend.dispose();
  });

  it("keeps the summary but swaps the actions for the explanation when blocked", async () => {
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
    // The announcer is the only live region here -- the explanation itself
    // is plain text, since the announcer already covers the appearance.
    expect(within(bar).getAllByRole("status")).toHaveLength(1);
    expect(within(bar).getByText(/offline snapshot/i)).toBeInTheDocument();
    // A blocked selection gets a different announcement -- there is nothing
    // to act on, so "available" would be misleading.
    expect(await within(bar).findByRole("status")).toHaveTextContent(
      "Selection actions unavailable for this selection.",
    );
    backend.dispose();
  });

  it("stays mounted, with Clear enabled and actions disabled, when the selection is off the current page", () => {
    const backend = mock();
    const onClear = vi.fn();
    renderWithProviders(
      <SelectionOperations items={[]} initiatedBy="test" selectedCount={3} onClear={onClear} />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("3 selected")).toBeVisible();
    expect(within(bar).getByRole("button", { name: /clear/i })).toBeEnabled();
    const group = within(bar).getByRole("group", { name: "File operations" });
    for (const button of within(group).getAllByRole("button")) {
      expect(button).toBeDisabled();
    }
    backend.dispose();
  });

  it("announces the bar's appearance exactly once, even as the selection and blocked state change underneath it", async () => {
    const backend = mock();
    const { rerender } = renderBar(
      <SelectionOperations
        items={[{ scanId: "scan-completed-01", nodeId: 1 }]}
        initiatedBy="test"
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    const announcer = await within(bar).findByRole("status");
    expect(announcer).toHaveTextContent("Selection actions available");

    rerender(
      <SelectionOperations
        items={[
          { scanId: "scan-completed-01", nodeId: 1 },
          { scanId: "scan-completed-01", nodeId: 2 },
        ]}
        initiatedBy="test"
        disabledReason="it's an offline snapshot"
      />,
    );
    rerender(
      <SelectionOperations
        items={[
          { scanId: "scan-completed-01", nodeId: 1 },
          { scanId: "scan-completed-01", nodeId: 2 },
        ]}
        initiatedBy="test"
      />,
    );

    expect(within(bar).getAllByRole("status")).toHaveLength(1);
    // The same node: a remounted announcer would re-fill and re-announce.
    expect(within(bar).getByRole("status")).toBe(announcer);
    backend.dispose();
  });
});
