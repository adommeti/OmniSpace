import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { act, type ComponentProps } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { SelectionOperations, useOperationEvents } from "@/features/operations";
import { OperationItemsTable } from "@/features/operations/components/OperationItemsTable";
import { createMockBackend, type MockBackendOptions, type OmniSpaceBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import type { OperationItemRef } from "@/lib/tauri";
import { AppErrorException } from "@/lib/tauri";
import { installMatchMedia } from "@/test/match-media";

import { renderApp, renderWithProviders } from "@/features/explorer/__tests__/helpers";

const NOW = new Date("2026-08-16T10:00:00Z");

function mock(options: Partial<MockBackendOptions> = {}) {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
    ...options,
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

async function selectionFrom(
  backend: ReturnType<typeof mock>,
  scanId: string,
  count: number,
): Promise<OperationItemRef[]> {
  const largest = await backend.getLargestFiles({ scanId, limit: 20 });
  return largest.items
    .filter((n) => n.node.objectType === "file")
    .slice(0, count)
    .map((n) => ({ scanId, nodeId: n.node.nodeId }));
}

/**
 * `SelectionOperations` learns a queued quarantine's prior share is done via
 * `useOperationEvents`, which in the real app is mounted once at the app
 * root (`AppProviders`) -- not by `renderWithProviders`. Mounting it here,
 * under the same `QueryClientProvider`, is what lets `backend.tick()` reach
 * the component's `useOperation` cache entry without a 15s poll.
 */
function OperationsHarness(props: ComponentProps<typeof SelectionOperations>) {
  useOperationEvents();
  return <SelectionOperations {...props} />;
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

  it("calls onStarted once a single operation has started, not once it finishes", async () => {
    const backend = mock();
    const items = await selection(backend, 2);
    const user = userEvent.setup();
    const onStarted = vi.fn();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" onStarted={onStarted} />,
      backend,
    );

    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^copy$/i }));
    const prompt = await screen.findByRole("dialog");
    await user.type(within(prompt).getByLabelText("Path"), "D:\\out");
    await user.click(within(prompt).getByRole("button", { name: /^copy$/i }));

    const preview = await screen.findByRole("dialog");
    await user.click(within(preview).getByRole("button", { name: /^copy$/i }));

    await waitFor(() => expect(onStarted).toHaveBeenCalledTimes(1));

    // Fired at the start, not the finish: nothing has been ticked yet, so
    // the operation this call names is still running.
    const [record] = await backend.listOperations();
    expect(record!.state).toBe("running");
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

  it("shows why Stop was refused, next to the running batch", async () => {
    const backend = mock();
    const items = await selection(backend, 3);
    const preview = await backend.previewOperation({
      kind: { kind: "copy", destination: "D:\\out" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test selection",
    });
    await backend.executeOperation(preview.operationId); // tickMs: null => stays running until ticked
    backend.cancelOperation = vi.fn().mockRejectedValue(
      new AppErrorException({
        code: "OPERATION_NOT_RUNNING",
        category: "validation",
        message: "That operation is not running.",
        retryable: false,
      }),
    );
    const user = userEvent.setup();
    renderApp(backend, "#/operations");
    const card = await screen.findByRole("region", { name: /copy progress/i });
    // The running row offers no Remove: the OPERATION_RUNNING path is not reachable from the UI.
    const journal = await screen.findByRole("table", { name: /file operation journal/i });
    expect(within(journal).queryByRole("button", { name: /remove journal entry/i })).toBeNull();
    await user.click(within(card).getByRole("button", { name: /stop/i }));
    expect(await within(card).findByRole("alert")).toHaveTextContent(/not running/i);
    expect(backend.cancelOperation).toHaveBeenCalledWith(preview.operationId);
    backend.dispose();
  });

  it("shows why a journal entry could not be removed, on that row", async () => {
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
    backend.deleteOperation = vi.fn().mockRejectedValue(
      new AppErrorException({
        code: "OPERATION_NOT_FOUND",
        category: "validation",
        message: "That operation is not in the journal.",
        retryable: false,
      }),
    );
    const user = userEvent.setup();
    renderApp(backend, "#/operations");
    const journal = await screen.findByRole("table", { name: /file operation journal/i });
    await user.click(
      within(journal).getByRole("button", { name: /remove journal entry for copy/i }),
    );
    expect(await within(journal).findByRole("alert")).toHaveTextContent(/not in the journal/i);
    expect(within(journal).getByText("Copy")).toBeVisible(); // row stays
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

  it("prefills copy, move and archive prompts from the Settings defaults", async () => {
    const backend = mock();
    const settings = await backend.getAppSettings();
    await backend.updateAppSettings({
      ...settings,
      operations: {
        collisionPolicy: "keepBoth",
        archiveFolder: "D:\\Archives",
        copyMoveDestination: "D:\\Staging",
      },
    });
    const items = await selection(backend);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });

    await user.click(within(bar).getByRole("button", { name: /^copy$/i }));
    let dialog = await screen.findByRole("dialog");
    await waitFor(() =>
      expect(within(dialog).getByRole("textbox", { name: "Path" })).toHaveValue("D:\\Staging"),
    );
    await user.click(within(dialog).getByRole("button", { name: /cancel/i }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    await user.click(within(bar).getByRole("button", { name: /^move$/i }));
    dialog = await screen.findByRole("dialog");
    await waitFor(() =>
      expect(within(dialog).getByRole("textbox", { name: "Path" })).toHaveValue("D:\\Staging"),
    );
    await user.click(within(dialog).getByRole("button", { name: /cancel/i }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    await user.click(within(bar).getByRole("button", { name: /archive to zip/i }));
    dialog = await screen.findByRole("dialog");
    await waitFor(() =>
      expect(within(dialog).getByRole("textbox", { name: "Path" })).toHaveValue("D:\\Archives"),
    );
    // The plan carries the configured collision policy: confirm and read the journal.
    await user.click(within(dialog).getByRole("button", { name: /archive to zip/i }));
    const preview = await screen.findByRole("dialog");
    await user.click(within(preview).getByRole("button", { name: /archive to zip/i }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    const [record] = await backend.listOperations();
    expect(record?.collisionPolicy).toBe("keepBoth");
    backend.dispose();
  });

  it("leaves the destination empty when no default is configured", async () => {
    const backend = mock();
    const items = await selection(backend);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^copy$/i }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByRole("textbox", { name: "Path" })).toHaveValue("");
    expect(within(dialog).getByRole("button", { name: /^copy$/i })).toBeDisabled();
    backend.dispose();
  });

  it("quarantine shows one row per share, tags suggestions, and runs one plan per share", async () => {
    const backend = mock();
    const settings = await backend.getAppSettings();
    await backend.updateAppSettings({
      ...settings,
      smbQuarantine: {
        shares: [
          { share: "\\\\fs02.corp.example\\home$", root: "\\\\fs02.corp.example\\home$\\q" },
        ],
      },
    });
    const local = await selectionFrom(backend, "scan-completed-01", 1);
    const share = await selectionFrom(backend, "scan-errors-01", 1);
    const user = userEvent.setup();
    const onStarted = vi.fn();
    const onClear = vi.fn();
    renderWithProviders(
      <OperationsHarness
        items={[...local, ...share]}
        initiatedBy="test selection"
        onStarted={onStarted}
        onClear={onClear}
      />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });
    const region = screen.getByRole("region", { name: "Selection actions" });
    await user.click(within(bar).getByRole("button", { name: /^quarantine$/i }));

    const dialog = await screen.findByRole("dialog");
    const localRow = await within(dialog).findByRole("textbox", {
      name: "Quarantine folder for Local drive",
    });
    expect(localRow).toHaveValue("C:\\.omnispace-quarantine");
    const shareRow = within(dialog).getByRole("textbox", {
      name: "Quarantine folder for \\\\fs02.corp.example\\home$",
    });
    expect(shareRow).toHaveValue("\\\\fs02.corp.example\\home$\\q");
    expect(within(dialog).getAllByText("suggested — not configured")).toHaveLength(1);
    expect(within(dialog).getByText("This will run as 2 operations, one per share.")).toBeVisible();

    await user.click(within(dialog).getByRole("button", { name: /^quarantine$/i }));

    // First preview: the local drive. Confirm it.
    // (`getByTitle` targets the summary "Destination" field exactly -- a
    // substring match over all text would also hit each item's own, longer,
    // destinationPath, which is built from this same root.)
    const preview = await screen.findByRole("dialog");
    expect(within(preview).getByTitle("C:\\.omnispace-quarantine")).toBeInTheDocument();
    await user.click(within(preview).getByRole("button", { name: /^quarantine$/i }));

    // Only one operation runs at a time (mirrors the real single-operation
    // queue): the next preview does not open while the local-drive
    // quarantine is still running -- a waiting status is shown instead.
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    const status = await screen.findByText(/Quarantining share 1 of 2/);
    expect(status.closest('[role="status"]')).toBeInTheDocument();
    expect(status).toHaveTextContent(
      "Quarantining share 1 of 2 — the next preview opens when this one finishes.",
    );
    // The first share has started, but a second is still queued -- the
    // selection this bar acts on must not be released yet, or the second
    // share would never get previewed.
    expect(onStarted).not.toHaveBeenCalled();
    // Clearing mid-batch would abandon the queued second share, so Clear is
    // locked for the same reason the action buttons are.
    expect(within(region).getByRole("button", { name: /clear/i })).toBeDisabled();

    const [firstRecord] = await backend.listOperations();
    if (!firstRecord) throw new Error("expected the local-drive operation to be recorded");
    await finish(backend, firstRecord.operationId);

    // The share's preview opens automatically once the first finishes.
    const next = await screen.findByRole("dialog");
    expect(within(next).getByTitle("\\\\fs02.corp.example\\home$\\q")).toBeInTheDocument();
    expect(screen.queryByText(/Quarantining share/)).toBeNull();
    await user.click(within(next).getByRole("button", { name: /^quarantine$/i }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    // Only now -- once the last share has started -- is the selection released.
    expect(onStarted).toHaveBeenCalledTimes(1);
    // Nothing is left queued or awaiting, so Clear works again.
    expect(within(region).getByRole("button", { name: /clear/i })).toBeEnabled();

    const journal = await backend.listOperations();
    expect(journal).toHaveLength(2);
    expect(journal.map((r) => r.kind.kind)).toEqual(["quarantine", "quarantine"]);
    backend.dispose();
  });

  it("keeps a blocked confirmation's preview open so retrying it just works", async () => {
    const backend = mock();
    const blockerItems = await selection(backend, 1);
    const blocker = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items: blockerItems,
      collisionPolicy: "skip",
      initiatedBy: "background",
    });
    await backend.executeOperation(blocker.operationId); // left running, never ticked

    // Spied after the blocker's own setup calls, so this counts only what
    // the UI below triggers: proof that the retry reuses the preview the
    // blocked confirmation already had, rather than asking for a new one.
    const previewSpy = vi.spyOn(backend, "previewOperation");

    const items = await selectionFrom(backend, "scan-completed-01", 1);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^quarantine$/i }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: /^quarantine$/i }));

    const preview = await screen.findByRole("dialog");
    await user.click(within(preview).getByRole("button", { name: /^quarantine$/i }));

    // The backend refuses while another operation is running; the preview
    // this would have consumed is left intact for the retry, and the error
    // renders inside it so it stays reachable while the dialog is open.
    await waitFor(() =>
      expect(within(screen.getByRole("dialog")).getByRole("alert")).toHaveTextContent(
        /wait for the running file operation to finish/i,
      ),
    );
    expect(screen.getByRole("dialog")).toBeInTheDocument();

    await finish(backend, blocker.operationId);

    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: /^quarantine$/i }),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    // The stale "already running" message does not linger after the retry
    // succeeds.
    expect(screen.queryByText(/wait for the running file operation to finish/i)).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();

    // One preview for the whole flow: the blocked confirmation and its retry
    // shared it, rather than the retry asking the backend for a fresh one.
    expect(previewSpy).toHaveBeenCalledTimes(1);

    const journal = await backend.listOperations();
    expect(journal).toHaveLength(2);
    expect(journal.map((r) => r.kind.kind)).toEqual(["permanentDelete", "quarantine"]);
    backend.dispose();
  });

  /**
   * Regression: a local-drive row's `share` is `null`, so keying rows on
   * `row.share ?? row.root` keys the row on the very field `onChange` edits.
   * Every keystroke would then change the key, React would remount the row's
   * `<Input>`, and focus (and everything typed) would be lost.
   */
  it("keeps focus while editing a local quarantine root", async () => {
    const backend = mock();
    const items = await selectionFrom(backend, "scan-completed-01", 1);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^quarantine$/i }));
    const dialog = await screen.findByRole("dialog");
    const localRow = await within(dialog).findByRole("textbox", {
      name: "Quarantine folder for Local drive",
    });

    await user.clear(localRow);
    await user.type(localRow, "C:\\Quarantine");

    expect(localRow).toHaveValue("C:\\Quarantine");
    expect(localRow).toHaveFocus();
    backend.dispose();
  });

  it("a single-share quarantine does not mention multiple operations", async () => {
    const backend = mock();
    const items = await selectionFrom(backend, "scan-completed-01", 2);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^quarantine$/i }));
    const dialog = await screen.findByRole("dialog");
    await within(dialog).findByRole("textbox", { name: "Quarantine folder for Local drive" });
    expect(within(dialog).queryByText(/one per share/)).toBeNull();
    backend.dispose();
  });
});

describe("destination picker in the prompt", () => {
  beforeEach(() => installMatchMedia(1920));

  async function openPrompt(
    backend: ReturnType<typeof mock>,
    user: ReturnType<typeof userEvent.setup>,
    button: RegExp,
    props: { contextPath?: string; count?: number } = {},
  ) {
    const items = await selection(backend, props.count ?? 2);
    renderWithProviders(
      <SelectionOperations
        items={items}
        initiatedBy="test selection"
        contextPath={props.contextPath}
      />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: button }));
    return screen.findByRole("dialog");
  }

  it("replaces the path with what the folder picker returns, and submits it", async () => {
    const pickDestination = vi.fn(() => "D:\\picked");
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    await user.click(within(prompt).getByRole("button", { name: "Edit destination folder" }));

    const field = within(prompt).getByLabelText("Path");
    await waitFor(() => expect(field).toHaveValue("D:\\picked"));
    await user.click(within(prompt).getByRole("button", { name: /^copy$/i }));

    const preview = await screen.findByRole("dialog");
    expect(within(preview).getByText("D:\\picked")).toBeVisible();
    backend.dispose();
  });

  it("returns focus to the field after a pick", async () => {
    const pickDestination = vi.fn(() => "D:\\picked");
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    await user.click(within(prompt).getByRole("button", { name: "Edit destination folder" }));

    const field = within(prompt).getByLabelText("Path");
    await waitFor(() => expect(field).toHaveValue("D:\\picked"));
    expect(field).toHaveFocus();
    backend.dispose();
  });

  it("opens the picker where the user has typed", async () => {
    const pickDestination = vi.fn(() => null);
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^move$/i);

    await user.type(within(prompt).getByLabelText("Path"), "D:\\typed");
    await user.click(within(prompt).getByRole("button", { name: "Edit destination folder" }));

    await waitFor(() => expect(pickDestination).toHaveBeenCalledWith("folder", "D:\\typed"));
    backend.dispose();
  });

  it("opens the picker at the prefilled default when nothing has been typed", async () => {
    const pickDestination = vi.fn(() => null);
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^quarantine$/i, {
      contextPath: "D:\\data\\a.bin",
    });

    const field = await within(prompt).findByRole("textbox", {
      name: "Quarantine folder for Local drive",
    });
    const prefilled = (field as HTMLInputElement).value;
    expect(prefilled).not.toBe("");
    await user.clear(field);
    await user.click(
      within(prompt).getByRole("button", { name: "Edit quarantine folder for Local drive" }),
    );

    await waitFor(() => expect(pickDestination).toHaveBeenCalledWith("folder", prefilled));
    backend.dispose();
  });

  it("picks into just the second row of a two-share quarantine prompt", async () => {
    const pickDestination = vi.fn(() => "\\\\fs02.corp.example\\home$\\picked");
    const backend = mock({ pickDestination });
    const settings = await backend.getAppSettings();
    await backend.updateAppSettings({
      ...settings,
      smbQuarantine: {
        shares: [
          { share: "\\\\fs02.corp.example\\home$", root: "\\\\fs02.corp.example\\home$\\q" },
        ],
      },
    });
    const local = await selectionFrom(backend, "scan-completed-01", 1);
    const share = await selectionFrom(backend, "scan-errors-01", 1);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={[...local, ...share]} initiatedBy="test selection" />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^quarantine$/i }));

    const dialog = await screen.findByRole("dialog");
    const localRow = await within(dialog).findByRole("textbox", {
      name: "Quarantine folder for Local drive",
    });
    const shareRow = within(dialog).getByRole("textbox", {
      name: "Quarantine folder for \\\\fs02.corp.example\\home$",
    });
    expect(localRow).toHaveValue("C:\\.omnispace-quarantine");
    expect(shareRow).toHaveValue("\\\\fs02.corp.example\\home$\\q");

    await user.click(
      within(dialog).getByRole("button", {
        name: "Edit quarantine folder for \\\\fs02.corp.example\\home$",
      }),
    );

    await waitFor(() => expect(shareRow).toHaveValue("\\\\fs02.corp.example\\home$\\picked"));
    expect(pickDestination).toHaveBeenCalledWith("folder", "\\\\fs02.corp.example\\home$\\q");
    expect(localRow).toHaveValue("C:\\.omnispace-quarantine");
    backend.dispose();
  });

  it("leaves a typed path untouched when the picker is cancelled", async () => {
    const pickDestination = vi.fn(() => null);
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    const field = within(prompt).getByLabelText("Path");
    await user.type(field, "D:\\typed");
    await user.click(within(prompt).getByRole("button", { name: "Edit destination folder" }));

    await waitFor(() => expect(pickDestination).toHaveBeenCalledTimes(1));
    expect(field).toHaveValue("D:\\typed");
    expect(within(prompt).getByRole("button", { name: /^copy$/i })).toBeEnabled();
    backend.dispose();
  });

  it("shows a picker failure in the prompt and still accepts a typed path", async () => {
    const pickDestination = vi.fn(() => {
      throw new AppErrorException({
        code: "DIALOG_FAILED",
        category: "internal",
        message: "The system dialog could not be opened.",
        retryable: true,
      });
    });
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    await user.click(within(prompt).getByRole("button", { name: "Edit destination folder" }));
    const alert = await within(prompt).findByRole("alert");
    expect(alert).toHaveTextContent("The system dialog could not be opened.");

    const field = within(prompt).getByLabelText("Path");
    expect(field).toBeEnabled();
    await user.type(field, "D:\\out");
    await user.click(within(prompt).getByRole("button", { name: /^copy$/i }));

    const preview = await screen.findByRole("dialog");
    expect(within(preview).getByText("D:\\out")).toBeVisible();
    backend.dispose();
  });

  it("clears a stale picker error once a new pick starts", async () => {
    const pickDestination = vi
      .fn()
      .mockImplementationOnce(() => {
        throw new AppErrorException({
          code: "DIALOG_FAILED",
          category: "internal",
          message: "The system dialog could not be opened.",
          retryable: true,
        });
      })
      .mockImplementationOnce(() => null);
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    await user.click(within(prompt).getByRole("button", { name: "Edit destination folder" }));
    await within(prompt).findByRole("alert");

    await user.click(within(prompt).getByRole("button", { name: "Edit destination folder" }));
    await waitFor(() => expect(pickDestination).toHaveBeenCalledTimes(2));
    expect(within(prompt).queryByRole("alert")).toBeNull();
    backend.dispose();
  });

  it("still refuses an empty path: the picker does not bypass validation", async () => {
    const pickDestination = vi.fn(() => null);
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    await user.clear(within(prompt).getByLabelText("Path"));
    await user.click(within(prompt).getByRole("button", { name: "Edit destination folder" }));
    await waitFor(() => expect(pickDestination).toHaveBeenCalledTimes(1));

    expect(within(prompt).getByRole("button", { name: /^copy$/i })).toBeDisabled();
    expect(await backend.listOperations()).toEqual([]);
    backend.dispose();
  });

  it("asks the save dialog for <selection>.zip inside the typed folder", async () => {
    const pickDestination = vi.fn(() => "D:\\out\\report.zip");
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /archive/i, {
      contextPath: "D:\\data\\report.pdf",
      count: 1,
    });

    await user.clear(within(prompt).getByLabelText("Path"));
    await user.type(within(prompt).getByLabelText("Path"), "D:\\out");
    await user.click(within(prompt).getByRole("button", { name: "Edit archive file" }));

    await waitFor(() =>
      expect(pickDestination).toHaveBeenCalledWith("archive", "D:\\out\\report.zip"),
    );
    await waitFor(() =>
      expect(within(prompt).getByLabelText("Path")).toHaveValue("D:\\out\\report.zip"),
    );
    backend.dispose();
  });

  it("names a multi-item archive selection.zip", async () => {
    const pickDestination = vi.fn(() => null);
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /archive/i, {
      contextPath: "D:\\data\\report.pdf",
      count: 3,
    });

    await user.clear(within(prompt).getByLabelText("Path"));
    await user.click(within(prompt).getByRole("button", { name: "Edit archive file" }));

    await waitFor(() => expect(pickDestination).toHaveBeenCalledWith("archive", "selection.zip"));
    backend.dispose();
  });

  it("offers no picker for rename", async () => {
    const pickDestination = vi.fn(() => "D:\\never");
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /rename/i, { count: 1 });

    expect(within(prompt).getByLabelText("New name")).toBeVisible();
    expect(within(prompt).queryByRole("button", { name: /^edit/i })).toBeNull();
    expect(pickDestination).not.toHaveBeenCalled();
    backend.dispose();
  });
});

describe("recycle across shares", () => {
  it("lists network-share items as unsupported and cannot be confirmed when nothing would act", async () => {
    const backend = mock();
    const items = await selectionFrom(backend, "scan-errors-01", 2);
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );

    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(await within(bar).findByRole("button", { name: /^recycle bin$/i }));

    const preview = await screen.findByRole("dialog");
    expect(
      within(preview).getByText(
        "Network locations have no Recycle Bin; those items will be refused rather than deleted.",
      ),
    ).toBeVisible();
    expect(within(preview).getByText("2 item(s) cannot take part in this operation")).toBeVisible();
    expect(within(preview).getAllByText("unsupported")).toHaveLength(2);
    expect(within(preview).getByRole("button", { name: /^recycle bin$/i })).toBeDisabled();
    backend.dispose();
  });

  it("keeps a mixed selection confirmable for the local items", async () => {
    const backend = mock();
    const items = [
      ...(await selectionFrom(backend, "scan-completed-01", 1)),
      ...(await selectionFrom(backend, "scan-errors-01", 1)),
    ];
    const user = userEvent.setup();
    renderWithProviders(
      <SelectionOperations items={items} initiatedBy="test selection" />,
      backend,
    );

    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(await within(bar).findByRole("button", { name: /^recycle bin$/i }));

    const preview = await screen.findByRole("dialog");
    expect(within(preview).getAllByText("unsupported")).toHaveLength(1);
    expect(within(preview).getByText("1 item(s) cannot take part in this operation")).toBeVisible();
    expect(within(preview).getByRole("button", { name: /^recycle bin$/i })).toBeEnabled();
    backend.dispose();
  });
});
