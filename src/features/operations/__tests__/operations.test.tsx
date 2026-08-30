import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { act } from "react";
import { beforeEach, describe, expect, it } from "vitest";

import { SelectionOperations } from "@/features/operations";
import { OperationItemsTable } from "@/features/operations/components/OperationItemsTable";
import { createMockBackend, type OmniSpaceBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import type { OperationItemRef } from "@/lib/tauri";
import { installMatchMedia } from "@/test/match-media";

import { renderApp, renderWithProviders } from "@/features/explorer/__tests__/helpers";

const NOW = new Date("2026-08-16T10:00:00Z");

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
  });
}

async function selection(backend: ReturnType<typeof mock>, count = 2): Promise<OperationItemRef[]> {
  const scans = await backend.listScans();
  const scan = scans.find((s) => s.state === "completed" || s.state === "completedWithErrors");
  if (!scan) throw new Error("the seed has no finished scan");
  const largest = await backend.getLargestFiles({ scanId: scan.scanId, limit: 20 });
  return largest.items
    .filter((n) => n.node.objectType === "file")
    .slice(0, count)
    .map((n) => ({ scanId: scan.scanId, nodeId: n.node.nodeId }));
}

/** Advance the simulated engine until the batch reaches a terminal state. */
async function finish(backend: OmniSpaceBackend & { tick: (n?: number) => void }, id: string) {
  for (let i = 0; i < 500; i += 1) {
    const record = await backend.getOperation(id);
    if (record.state !== "running") return record;
    await act(async () => {
      backend.tick(5);
    });
  }
  throw new Error("operation never finished");
}

describe("file operations", () => {
  beforeEach(() => installMatchMedia(1920));

  it("offers no way to start an operation from the operations page itself", async () => {
    const backend = mock();
    renderApp(backend, "#/operations");

    expect(await screen.findByRole("heading", { level: 2, name: "Operations" })).toBeVisible();
    expect(await backend.listOperations()).toEqual([]);
    // The journal is where operations are read, never where they begin.
    expect(screen.queryByRole("group", { name: "File operations" })).toBeNull();
    expect(await screen.findByText(/no file operations yet/i)).toBeVisible();
    backend.dispose();
  });

  it("previews before it acts, and does nothing if the confirmation is dismissed", async () => {
    const backend = mock();
    const items = await selection(backend);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );

    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /permanent delete/i }));

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/cannot be undone/i)).toBeVisible();
    // The plan was described, not run.
    expect(await backend.listOperations()).toEqual([]);

    await user.click(within(dialog).getByRole("button", { name: /cancel/i }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(await backend.listOperations()).toEqual([]);
    backend.dispose();
  });

  /**
   * "Nothing was run" is the visible half. The other half is that dismissing
   * the dialog releases the plan the backend resolved for it: a preview holds
   * every resolved item, and a confirmation the user walked away from has no
   * claim on that memory. Asserting the id is no longer executable is the only
   * way to see it from here -- there is no UI for what the backend still holds.
   */
  it("releases the previewed plan when the confirmation is dismissed", async () => {
    const backend = mock();
    const items = await selection(backend);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );

    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /permanent delete/i }));
    const dialog = await screen.findByRole("dialog");

    const previews = await backend.listOperations();
    expect(previews).toEqual([]);

    await user.click(within(dialog).getByRole("button", { name: /cancel/i }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    // Preview again to learn the id the dismissed one would have had, then
    // confirm the dismissed plan is gone rather than merely unreferenced.
    const fresh = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test selection",
    });
    const dismissedId = `op-${NOW.getTime().toString(16)}-1`;
    expect(fresh.operationId).not.toBe(dismissedId);
    await expect(backend.executeOperation(dismissedId)).rejects.toMatchObject({
      error: { code: "OPERATION_NOT_PREVIEWED" },
    });
    backend.dispose();
  });

  it("keeps permanent delete separate from recycle and quarantine", async () => {
    const backend = mock();
    const items = await selection(backend);
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );

    const bar = await screen.findByRole("group", { name: "File operations" });
    const recycle = await within(bar).findByRole("button", { name: /recycle bin/i });
    const quarantine = within(bar).getByRole("button", { name: /quarantine/i });
    const permanent = within(bar).getByRole("button", { name: /permanent delete/i });

    // Three distinct actions; the destructive one is styled differently from
    // the two recoverable ones (UX_SPEC §12).
    expect(recycle.className).not.toBe(permanent.className);
    expect(quarantine.className).not.toBe(permanent.className);
    expect(recycle.className).toBe(quarantine.className);
    backend.dispose();
  });

  it("asks for a destination before it can preview a copy", async () => {
    const backend = mock();
    const items = await selection(backend);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );

    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^copy$/i }));

    const prompt = await screen.findByRole("dialog");
    const confirm = within(prompt).getByRole("button", { name: /^copy$/i });
    expect(confirm).toBeDisabled();

    await user.type(within(prompt).getByLabelText("Path"), "D:\\out");
    await user.click(confirm);

    const preview = await screen.findByRole("dialog");
    expect(within(preview).getByText("D:\\out")).toBeVisible();
    expect(within(preview).getByText(/nothing is removed/i)).toBeVisible();
    backend.dispose();
  });

  it("runs a confirmed plan and records every item in the journal", async () => {
    const backend = mock();
    const items = await selection(backend, 3);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );

    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^copy$/i }));
    const prompt = await screen.findByRole("dialog");
    await user.type(within(prompt).getByLabelText("Path"), "D:\\out");
    await user.click(within(prompt).getByRole("button", { name: /^copy$/i }));

    const preview = await screen.findByRole("dialog");
    await user.click(within(preview).getByRole("button", { name: /^copy$/i }));

    await waitFor(async () => expect((await backend.listOperations()).length).toBe(1));
    const [record] = await backend.listOperations();
    const finished = await finish(backend, record!.operationId);
    expect(finished.processedItems).toBe(items.length);

    const page = await backend.getOperationItems({
      operationId: record!.operationId,
      page: { offset: 0, limit: 50 },
    });
    expect(page.items).toHaveLength(items.length);
    expect(page.items.every((i) => i.outcome !== "pending")).toBe(true);
    expect(record!.initiatedBy).toBe("test selection");
    backend.dispose();
  });

  it("shows a finished batch in the journal with its per-item outcomes", async () => {
    const backend = mock();
    const items = await selection(backend, 3);
    const preview = await backend.previewOperation({
      kind: { kind: "copy", destination: "D:\\out" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test selection",
    });
    await backend.executeOperation(preview.operationId);
    for (let i = 0; i < 200; i += 1) {
      const record = await backend.getOperation(preview.operationId);
      if (record.state !== "running") break;
      backend.tick(5);
    }

    const user = userEvent.setup();
    renderApp(backend, "#/operations");

    const journal = await screen.findByRole("table", { name: /file operation journal/i });
    expect(within(journal).getByText("Copy")).toBeVisible();

    await user.click(within(journal).getByRole("button", { name: /show items for copy/i }));
    await waitFor(() =>
      expect(screen.getByRole("table", { name: /items in this operation/i })).toBeVisible(),
    );
    const itemsTable = screen.getByRole("table", { name: /items in this operation/i });
    expect(within(itemsTable).getAllByRole("row").length).toBeGreaterThan(1);
    backend.dispose();
  });

  it("says when a move left both the copy and the original behind", async () => {
    const backend = mock();
    const message = "Copied to D:\\out\\a.bin but the original at C:\\a.bin could not be removed";
    backend.getOperationItems = async () => ({
      items: [
        {
          itemId: 1,
          scanId: "scan",
          nodeId: 1,
          sourcePath: "C:\\a.bin",
          size: 10,
          outcome: "failed",
          issue: "copiedNotRemoved",
          osCode: 13,
          message,
        },
      ],
      total: 1,
      offset: 0,
      partial: false,
    });
    renderWithProviders(<OperationItemsTable operationId="op-1" />, backend);

    const cell = await screen.findByText(/copied, but the original could not be removed/i);
    expect(cell).toBeVisible();
    expect(cell).toHaveAttribute("title", message);
    expect(cell).toHaveTextContent("(code 13)");
    backend.dispose();
  });
});
