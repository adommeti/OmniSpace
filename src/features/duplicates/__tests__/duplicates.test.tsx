import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { act } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { createMockBackend, type OmniSpaceBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import {
  AppErrorException,
  DEFAULT_DUPLICATE_CONFIG,
  isActiveDuplicateRun,
  MAX_PAGE_SIZE,
  type PageRequest,
} from "@/lib/tauri";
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
async function startWithNoMinimum(
  user: ReturnType<typeof userEvent.setup>,
  setup: HTMLElement,
  box: HTMLElement = within(setup).getAllByRole("checkbox")[0]!,
) {
  if (box.getAttribute("aria-checked") !== "true") await user.click(box);
  await user.selectOptions(within(setup).getByLabelText("Smallest file to consider"), "No minimum");
  await user.click(within(setup).getByRole("button", { name: /start analysis/i }));
}

/**
 * Advance the simulated engine until every run reaches a terminal state.
 * Checks the whole list, not just the first entry: the mock's clock is
 * frozen in these tests, so two runs started back to back share the same
 * `startedAt` and sort no differently than insertion order -- the newest run
 * is not reliably at index 0.
 */
async function finishRun(backend: OmniSpaceBackend & { tick: (n?: number) => void }) {
  for (let i = 0; i < 500; i += 1) {
    const runs = await backend.listDuplicateRuns();
    if (runs.length > 0 && !runs.some(isActiveDuplicateRun)) return;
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

  it("preselects nothing, offers no select-all and never nominates a copy", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const setup = await screen.findByRole("region", { name: "New analysis" });
    await startWithNoMinimum(user, setup);
    await finishRun(backend);

    const groups = await screen.findByRole("region", { name: /confirmed groups/i });
    await user.click(within(groups).getAllByRole("button", { expanded: false })[0]!);
    const table = within(groups).getByRole("table");

    // Members are selectable one at a time, and none is selected on load.
    const boxes = within(table).getAllByRole("checkbox");
    expect(boxes.length).toBeGreaterThan(1);
    for (const box of boxes) expect(box).toHaveAttribute("aria-checked", "false");
    expect(within(groups).queryByRole("checkbox", { name: /select all/i })).toBeNull();
    expect(within(table).queryAllByRole("radio")).toHaveLength(0);

    // No control selects more than one row.
    await user.click(boxes[0]!);
    expect(within(table).getAllByRole("checkbox", { checked: true })).toHaveLength(1);
    expect(screen.queryByRole("region", { name: "Selection actions" })).not.toBeNull();

    // And nothing in the results says which copy to remove.
    expect(within(groups).queryByText(/safe to delete/i)).toBeNull();
    expect(within(groups).queryByRole("button", { name: /delete duplicates?/i })).toBeNull();
    expect(within(groups).queryByRole("button", { name: /clean ?up/i })).toBeNull();
  });

  it("shows k of n selected on the group and notes when every copy is selected", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const setup = await screen.findByRole("region", { name: "New analysis" });
    await startWithNoMinimum(user, setup);
    await finishRun(backend);

    const groups = await screen.findByRole("region", { name: /confirmed groups/i });
    const header = within(groups).getAllByRole("button", { expanded: false })[0]!;
    const memberCount = Number(/(\d+) identical files/.exec(header.textContent ?? "")?.[1]);
    expect(memberCount).toBeGreaterThan(1);
    await user.click(header);
    const table = within(groups).getByRole("table");
    const boxes = within(table).getAllByRole("checkbox");

    // Members share a basename ("Select report.pdf" x4 is ambiguous), so the
    // directory is folded into the accessible name instead of a description.
    for (const box of boxes) {
      const path = box.closest("tr")!.querySelector("span[title]")!.getAttribute("title")!;
      const cut = Math.max(path.lastIndexOf("\\"), path.lastIndexOf("/"));
      expect(box).toHaveAccessibleName(`Select ${path.slice(cut + 1)} in ${path.slice(0, cut)}`);
    }
    expect(new Set(boxes.map((box) => box.getAttribute("aria-label"))).size).toBe(boxes.length);
    expect(boxes[0]).not.toHaveAttribute("aria-describedby");

    await user.click(boxes[0]!);
    expect(within(groups).getByText(`1 of ${memberCount} selected`)).toBeVisible();
    expect(within(groups).queryByText(/every copy in this group/i)).toBeNull();

    for (const box of boxes.slice(1, memberCount)) await user.click(box);
    expect(within(groups).getByText(`${memberCount} of ${memberCount} selected`)).toBeVisible();
    expect(within(groups).getByText(/every copy in this group is selected/i)).toBeVisible();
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

  it("keeps the selection across group pages and totals it in the bottom bar", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const setup = await screen.findByRole("region", { name: "New analysis" });
    // Two scopes make enough groups to page at 50 per page in the mock.
    const scopes = within(setup).getAllByRole("checkbox");
    expect(scopes.length).toBeGreaterThan(1);
    for (const box of scopes.slice(0, 2)) await user.click(box);
    await startWithNoMinimum(user, setup, scopes[0]!);
    await finishRun(backend);

    const groups = await screen.findByRole("region", { name: /confirmed groups/i });
    const [first, second] = within(groups).getAllByRole("button", { expanded: false });
    await user.click(first!);
    const firstBoxes = within(within(groups).getByRole("table")).getAllByRole("checkbox");
    await user.click(firstBoxes[0]!);

    const bar = await screen.findByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText(/^1 selected across 1 group · /)).toBeVisible();

    await user.click(second!);
    const secondBoxes = within(within(groups).getByRole("table")).getAllByRole("checkbox");
    await user.click(secondBoxes[0]!);
    expect(within(bar).getByText(/^2 selected across 2 groups · /)).toBeVisible();

    // Paging away and back does not lose the ticks. The mock produces more
    // than 50 groups for two scopes, so a Next button is guaranteed here.
    const next = within(groups).getByRole("button", { name: "Next" });
    await user.click(next);
    await user.click(within(groups).getByRole("button", { name: "Prev" }));
    expect(within(bar).getByText(/^2 selected across 2 groups · /)).toBeVisible();

    // The bar carries the same actions the explorer offers, and Clear empties it.
    expect(within(bar).getByRole("group", { name: "File operations" })).toBeInTheDocument();
    await user.click(within(bar).getByRole("button", { name: /clear/i }));
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Selection actions" })).toBeNull(),
    );
  });

  it("clears the selection when the user switches to another analysis", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const setup = await screen.findByRole("region", { name: "New analysis" });
    await startWithNoMinimum(user, setup);
    await finishRun(backend);
    await startWithNoMinimum(user, setup);
    await finishRun(backend);

    const groups = await screen.findByRole("region", { name: /confirmed groups/i });
    await user.click(within(groups).getAllByRole("button", { expanded: false })[0]!);
    await user.click(within(within(groups).getByRole("table")).getAllByRole("checkbox")[0]!);
    expect(await screen.findByRole("region", { name: "Selection actions" })).toBeVisible();

    const picker = screen.getByLabelText("Choose a duplicate analysis");
    const other = [...picker.querySelectorAll("option")].find(
      (o) => o.value !== (picker as HTMLSelectElement).value,
    )!;
    await user.selectOptions(picker, other.value);
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: "Selection actions" })).toBeNull(),
    );
  });

  it("lets an imported scan start an analysis and labels it as a snapshot", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const setup = await screen.findByRole("region", { name: "New analysis" });
    const imported = within(setup).getByRole("checkbox", {
      name: /include imported: fs03 finance/i,
    });
    expect(within(imported.closest("label")!).getByText(/imported snapshot/i)).toBeVisible();
    expect(imported).toHaveAccessibleName(/imported snapshot/i);

    await startWithNoMinimum(user, setup, imported);
    await waitFor(async () => expect((await backend.listDuplicateRuns()).length).toBe(1));
    await finishRun(backend);

    expect(await screen.findByRole("region", { name: /confirmed groups/i })).toBeVisible();

    // The run reads; operating on its members does not.
    const groups = screen.getByRole("region", { name: /confirmed groups/i });
    await user.click(within(groups).getAllByRole("button", { expanded: false })[0]!);
    await user.click(within(within(groups).getByRole("table")).getAllByRole("checkbox")[0]!);
    const bar = await screen.findByRole("region", { name: "Selection actions" });
    expect(within(bar).queryByRole("group", { name: "File operations" })).toBeNull();
    expect(within(bar).getByText(/still find duplicates in it/i)).toBeVisible();
  });

  it("fails closed on the imported-scan gate when the scan list could not be loaded", async () => {
    const { backend } = recording(mock());
    // Seeded directly on the backend rather than through the setup form: the
    // duplicate engine reads scan content straight from storage, not through
    // `listScans`, so a run can exist even while that query is broken -- and
    // that is exactly the case this test needs to reach.
    await backend.startDuplicateRun({
      config: {
        scopes: [{ scanId: "scan-completed-01", nodeId: null }],
        minSizeBytes: 1,
        fingerprint: DEFAULT_DUPLICATE_CONFIG.fingerprint,
        verifyBytes: DEFAULT_DUPLICATE_CONFIG.verifyBytes,
        performancePreset: DEFAULT_DUPLICATE_CONFIG.performancePreset,
      },
    });
    await finishRun(backend);
    backend.listScans = vi.fn().mockRejectedValue(new Error("scan list unavailable"));

    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");

    const groups = await screen.findByRole("region", { name: /confirmed groups/i });
    await user.click(within(groups).getAllByRole("button", { expanded: false })[0]!);
    await user.click(within(within(groups).getByRole("table")).getAllByRole("checkbox")[0]!);

    // Whether the selection touches an imported (read-only) snapshot cannot
    // be known without the scan list, so operations stay blocked rather than
    // silently allowed.
    const bar = await screen.findByRole("region", { name: "Selection actions" });
    expect(within(bar).queryByRole("group", { name: "File operations" })).toBeNull();
    // Blocked while the list is loading, and still blocked — with the retry
    // hint — once the query has given up (one retry, so past a second).
    expect(within(bar).getByText(/offline-snapshot check cannot be made/i)).toBeVisible();
    await waitFor(() => expect(within(bar).getByText(/could not be loaded/i)).toBeVisible(), {
      timeout: 4000,
    });
    expect(within(bar).queryByRole("group", { name: "File operations" })).toBeNull();
  });

  it("shows why Cancel was refused", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");
    const setup = await screen.findByRole("region", { name: "New analysis" });
    await startWithNoMinimum(user, setup);
    await waitFor(async () => expect((await backend.listDuplicateRuns()).length).toBe(1));
    backend.cancelDuplicateRun = vi.fn().mockRejectedValue(
      new AppErrorException({
        code: "DUPLICATE_RUN_NOT_FOUND",
        category: "validation",
        message: "That duplicate analysis does not exist.",
        retryable: false,
      }),
    );
    const status = await screen.findByRole("region", { name: /running/i });
    await user.click(within(status).getByRole("button", { name: "Cancel" }));
    expect(
      await within(status).findByText("That duplicate analysis does not exist."),
    ).toHaveAttribute("role", "alert");
  });

  it("shows why Delete analysis was refused and keeps the run on screen", async () => {
    const { backend } = recording(mock());
    const user = userEvent.setup();
    renderApp(backend, "#/duplicates");
    const setup = await screen.findByRole("region", { name: "New analysis" });
    await startWithNoMinimum(user, setup);
    await waitFor(async () => expect((await backend.listDuplicateRuns()).length).toBe(1));
    await finishRun(backend);
    backend.deleteDuplicateRun = vi.fn().mockRejectedValue(
      new AppErrorException({
        code: "DUPLICATE_RUN_ACTIVE",
        category: "validation",
        message: "Cancel the analysis before deleting it.",
        retryable: false,
      }),
    );
    await user.click(screen.getByRole("button", { name: "Delete analysis" }));
    expect(await screen.findByText("Cancel the analysis before deleting it.")).toHaveAttribute(
      "role",
      "alert",
    );
    expect(screen.getByRole("button", { name: "Delete analysis" })).toBeEnabled();
  });
});
