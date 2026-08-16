import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { act } from "react";
import { beforeEach, describe, expect, it } from "vitest";

import { createMockBackend, type OmniSpaceBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { MAX_PAGE_SIZE, type PageRequest } from "@/lib/tauri";
import { installMatchMedia } from "@/test/match-media";

import { renderApp } from "@/features/explorer/__tests__/helpers";

const NOW = new Date("2026-08-15T14:00:00Z");

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
  });
}

/** Record every duplicate call so paging can be asserted, like the explorer. */
function recording(inner: ReturnType<typeof mock>) {
  const calls: { method: string; page?: PageRequest }[] = [];
  const wrap =
    <A, R>(method: string, fn: (args: A) => Promise<R>, page: (a: A) => PageRequest | undefined) =>
    async (args: A) => {
      calls.push({ method, page: page(args) });
      return fn(args);
    };
  const backend: OmniSpaceBackend & { tick: (n?: number) => void } = {
    ...inner,
    getDuplicateGroups: wrap(
      "getDuplicateGroups",
      (a: { runId: string; page: PageRequest }) => inner.getDuplicateGroups(a),
      (a) => a.page,
    ),
    getDuplicateGroupFiles: wrap(
      "getDuplicateGroupFiles",
      (a: { runId: string; groupId: number; page: PageRequest }) => inner.getDuplicateGroupFiles(a),
      (a) => a.page,
    ),
    getDuplicateFailures: wrap(
      "getDuplicateFailures",
      (a: { runId: string; page: PageRequest }) => inner.getDuplicateFailures(a),
      (a) => a.page,
    ),
    tick: (n = 1) => inner.tick(n),
  };
  return { backend, calls };
}

/**
 * The mock's synthetic files are small, so the tests drop the 1 MB default
 * minimum; the real default exists to keep tiny files out of a real run.
 */
async function startWithNoMinimum(user: ReturnType<typeof userEvent.setup>, setup: HTMLElement) {
  await user.click(within(setup).getAllByRole("checkbox")[0]!);
  await user.selectOptions(within(setup).getByLabelText("Smallest file to consider"), "No minimum");
  await user.click(within(setup).getByRole("button", { name: /start analysis/i }));
}

/** Advance the simulated engine until the run reaches a terminal state. */
async function finishRun(backend: OmniSpaceBackend & { tick: (n?: number) => void }) {
  for (let i = 0; i < 500; i += 1) {
    const runs = await backend.listDuplicateRuns();
    if (runs.length > 0 && runs[0]?.state !== "running") return;
    await act(async () => {
      backend.tick(5);
    });
  }
  throw new Error("run never finished");
}

describe("duplicates workspace", () => {
  beforeEach(() => installMatchMedia(1920));

  it("does nothing until the user starts an analysis, then shows confirmed groups", async () => {
    const { backend, calls } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    expect(await screen.findByRole("heading", { level: 2, name: "Duplicates" })).toBeVisible();
    // Explicit by design: no run exists and nothing has been read.
    expect(await backend.listDuplicateRuns()).toEqual([]);
    expect(calls).toEqual([]);

    const setup = await screen.findByRole("region", { name: "New analysis" });
    const boxes = within(setup).getAllByRole("checkbox");
    expect(boxes.length).toBeGreaterThan(0);
    const start = within(setup).getByRole("button", { name: /start analysis/i });
    expect(start).toBeDisabled();

    await user.click(boxes[0]!);
    expect(start).toBeEnabled();
    await user.selectOptions(
      within(setup).getByLabelText("Smallest file to consider"),
      "No minimum",
    );
    await user.click(start);

    await waitFor(async () => expect((await backend.listDuplicateRuns()).length).toBe(1));
    await finishRun(backend);

    const groups = await screen.findByRole("region", { name: /confirmed groups/i });
    const rows = within(groups).getAllByRole("button", { expanded: false });
    expect(rows.length).toBeGreaterThan(0);
    expect(within(groups).getAllByText(/recoverable/i).length).toBeGreaterThan(0);

    // Members load only for the group the user opens.
    expect(calls.some((c) => c.method === "getDuplicateGroupFiles")).toBe(false);
    await user.click(rows[0]!);
    await waitFor(() =>
      expect(calls.some((c) => c.method === "getDuplicateGroupFiles")).toBe(true),
    );
    expect(within(groups).getByRole("columnheader", { name: "Path" })).toBeVisible();

    // Every paged request stays inside the Rust clamp.
    for (const call of calls) {
      expect(call.page, `${call.method} must send a page`).toBeDefined();
      expect(call.page!.limit).toBeLessThanOrEqual(MAX_PAGE_SIZE);
    }
  });

  it("never offers to delete a duplicate or preselects a copy", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const setup = await screen.findByRole("region", { name: "New analysis" });
    await startWithNoMinimum(user, setup);
    await finishRun(backend);

    const groups = await screen.findByRole("region", { name: /confirmed groups/i });
    await user.click(within(groups).getAllByRole("button", { expanded: false })[0]!);
    const table = within(groups).getByRole("table");

    // No selection affordance and no destructive verb anywhere in the results.
    expect(within(table).queryAllByRole("checkbox")).toHaveLength(0);
    expect(within(table).queryAllByRole("radio")).toHaveLength(0);
    expect(within(groups).queryByText(/safe to delete/i)).toBeNull();
    expect(within(groups).queryByRole("button", { name: /delete duplicates?/i })).toBeNull();
    expect(within(groups).queryByRole("button", { name: /clean ?up/i })).toBeNull();
  });

  it("surfaces skipped candidates rather than hiding a coverage gap", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const setup = await screen.findByRole("region", { name: "New analysis" });
    await startWithNoMinimum(user, setup);
    await finishRun(backend);

    const runs = await backend.listDuplicateRuns();
    const run = runs[0]!;
    if (run.failureCount > 0) {
      const failures = await screen.findByRole("region", { name: /skipped candidates/i });
      expect(within(failures).getByText(/could not be compared/i)).toBeVisible();
      expect(await screen.findByText(/completed with errors/i)).toBeVisible();
    } else {
      expect(await screen.findByText(/every candidate was read/i)).toBeVisible();
    }
  });

  it("refuses a second analysis while one is running and can cancel the first", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const setup = await screen.findByRole("region", { name: "New analysis" });
    await startWithNoMinimum(user, setup);

    await waitFor(async () => expect((await backend.listDuplicateRuns()).length).toBe(1));
    expect(await within(setup).findByText(/an analysis is already running/i)).toBeVisible();
    expect(within(setup).getByRole("button", { name: /start analysis/i })).toBeDisabled();

    const status = await screen.findByRole("region", { name: /running/i });
    await user.click(within(status).getByRole("button", { name: "Cancel" }));
    await act(async () => {
      backend.tick(1);
    });
    await waitFor(async () => {
      const runs = await backend.listDuplicateRuns();
      expect(runs[0]?.state).toBe("cancelled");
    });
  });
});
