import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { act } from "react";
import { describe, expect, it } from "vitest";

import { renderApp, stubGridViewport } from "@/features/explorer/__tests__/helpers";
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

/** Selects the first two rows of the Files grid via keyboard, as a real user would. */
async function selectTwoRows(user: ReturnType<typeof userEvent.setup>) {
  const grid = await screen.findByRole("grid", { name: "Files" });
  await waitFor(() =>
    expect(grid.querySelectorAll('[role="row"][data-index]').length).toBeGreaterThan(1),
  );
  const firstRow = grid.querySelector<HTMLElement>('[role="row"][data-index="0"]')!;
  firstRow.focus();
  await user.keyboard(" ");
  await user.keyboard("{Shift>}{ArrowDown}{/Shift}");
  expect(await screen.findByText(/2 selected/)).toBeInTheDocument();
}

/**
 * This exercises exactly the path that used to give the user no feedback at
 * all: `SelectionOperations` lives in the scan workspace (`FilesView`), not
 * on the Operations page, and its `onStarted` (then `onCompleted`) only ever cleared the
 * selection (Phase 16, Task 1). The route stays on the Files view throughout
 * — the Operations page is never mounted.
 */
describe("operation started announcement", () => {
  it("names the operation and points at the Operations page, off the Operations route", async () => {
    const restore = stubGridViewport(600);
    installMatchMedia(1920);
    const backend = mock();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01/files");

    await selectTwoRows(user);
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^recycle bin$/i }));
    const preview = await screen.findByRole("dialog");
    await user.click(within(preview).getByRole("button", { name: /^recycle bin$/i }));

    // The toolbar (and this SelectionOperations instance) is gone the moment
    // the batch is accepted: onStarted clears the selection synchronously.
    await waitFor(() =>
      expect(screen.queryByRole("group", { name: "File operations" })).toBeNull(),
    );

    // The announcement survives that unmount because it is mounted once at
    // the app root, not nested inside the toolbar that just disappeared.
    const status = await screen.findByText(/recycle bin started/i);
    expect(status.closest('[role="status"]')).toBeInTheDocument();
    expect(screen.getByText(/track it on the operations page/i)).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: /dismiss/i }));
    await waitFor(() => expect(screen.queryByText(/recycle bin started/i)).toBeNull());

    backend.dispose();
    restore();
  });

  /**
   * `useOperation` polls on its own (`refetchInterval` while active), so
   * watching *its* progress figure would pass even if `useOperationEvents`
   * were never mounted at all — polling would eventually catch up on its
   * own and mask the bug. `useScan`, which `StaleScanNotice` reads, has no
   * such poll: the only way it learns a batch just made this scan's results
   * stale is the `invalidateQueries({ queryKey: ["scans"] })` inside
   * `useOperationEvents`'s "state" handler. So this is what actually proves
   * the cache updates off the Operations route: it can only happen if that
   * hook is subscribed somewhere other than the (unmounted) Operations page.
   */
  /**
   * `useOperation`'s `refetchInterval` is a 15s backstop, not the mechanism.
   * jsdom's clock is real here and no test runs for fifteen seconds, so the
   * only thing that can move this figure inside the assertion window is
   * `useOperationEvents` writing the event's record into the cache. If the
   * backstop is ever shortened back toward the event cadence, this test stops
   * proving anything -- which is the reason it says so here rather than
   * asserting on a timer.
   */
  it("advances the progress figure from events alone, with no poll in the window", async () => {
    const restore = stubGridViewport(600);
    installMatchMedia(1920);
    const backend = mock();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01/files");

    await selectTwoRows(user);
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^recycle bin$/i }));
    const preview = await screen.findByRole("dialog");
    await user.click(within(preview).getByRole("button", { name: /^recycle bin$/i }));

    // The record `executeOperation` returned is already in the cache, so the
    // announcement opens at zero. Nothing has processed an item yet.
    const status = await screen.findByText(/recycle bin started/i);
    expect(status.textContent).toMatch(/0 of 2 done/);

    act(() => backend.tick(1));

    await waitFor(() =>
      expect(screen.getByText(/recycle bin started/i).textContent).toMatch(/2 of 2 done/),
    );

    backend.dispose();
    restore();
  });

  it("marks the scan stale off the Operations route, once the batch finishes", async () => {
    const restore = stubGridViewport(600);
    installMatchMedia(1920);
    const backend = mock();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01/files");

    expect(screen.queryByText(/out of date/i)).toBeNull();

    await selectTwoRows(user);
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: /^recycle bin$/i }));
    const preview = await screen.findByRole("dialog");
    await user.click(within(preview).getByRole("button", { name: /^recycle bin$/i }));

    // Still on the Files route throughout — never the Operations page.
    act(() => backend.tick(1));
    expect(await screen.findByText(/out of date/i)).toBeInTheDocument();

    backend.dispose();
    restore();
  });
});
