import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { MAX_PAGE_SIZE } from "@/lib/tauri";
import { installMatchMedia } from "@/test/match-media";

import { LIMITS } from "../hooks";
import {
  BIG_CHILDREN_PER_DIR,
  BIG_SCAN_ID,
  BIG_TOTAL_ROWS,
  assertBounded,
  createBigBackend,
  recordingBackend,
  renderApp,
  stubGridViewport,
} from "./helpers";

/**
 * Proof for the phase's critical constraint: against a backend that reports
 * 2,000,001 rows, no component ever asks for "all files" or "the whole tree",
 * every request carries a limit within the Rust clamps, and the DOM stays
 * small no matter how large the reported totals are.
 */
describe("explorer never requests unbounded data (2M-row backend)", () => {
  let restore: () => void;
  beforeEach(() => {
    installMatchMedia(1920);
    restore = stubGridViewport(600);
  });
  afterEach(() => restore());

  it("overview + tree: every call is a bounded page or breakdown", async () => {
    const { backend, calls } = recordingBackend(createBigBackend());
    const user = userEvent.setup();
    renderApp(backend, `#/scans/${BIG_SCAN_ID}`);

    expect(
      await screen.findByRole("heading", { level: 2, name: "Big fixture (2M rows)" }),
    ).toBeVisible();
    // Summary cards use the scope summary (2M-row totals appear without loading rows).
    const cards = await screen.findAllByText("1,920,000");
    expect(cards.length).toBeGreaterThan(0);

    // Tree: root expanded lazily; the root has 80,200 children but only one page is loaded.
    const tree = await screen.findByRole("tree", { name: "Folder tree" });
    await within(tree).findByText("dir-2");
    // "Show more" is itself a role="treeitem" (the ARIA treeview pattern for
    // a pagination control - see DirectoryTree.tsx), so it's excluded here
    // by name: this assertion is about bounded *data* rows, not the control
    // that requests more of them.
    const dataRows = () =>
      within(tree)
        .getAllByRole("treeitem")
        .filter((el) => !/^Show more|^Browse all/.test(el.textContent ?? ""));
    expect(dataRows().length).toBeLessThanOrEqual(LIMITS.treePage + 1);
    // "Show more" loads exactly one more bounded page.
    await user.click(within(tree).getByRole("button", { name: /Show more/ }));
    await waitFor(() => expect(dataRows().length).toBeLessThanOrEqual(LIMITS.treePage * 2 + 1));
    const treeCalls = calls.filter((c) => c.method === "listChildren");
    for (const c of treeCalls)
      expect(c.requested).toBeLessThanOrEqual(
        LIMITS.treePage <= LIMITS.treemapTiles ? LIMITS.treemapTiles : LIMITS.treePage,
      );
    // Expanding a directory with 25,000 children fetches one page.
    await user.click(within(tree).getByRole("treeitem", { name: /^dir-2,/ }));
    // (click selects the scope; expand via keyboard ArrowRight)
    within(tree)
      .getByRole("treeitem", { name: /^dir-2,/ })
      .focus();
    await user.keyboard("{ArrowRight}");
    await within(tree).findAllByText(/file-/);
    const dir2Calls = calls.filter(
      (c) => c.method === "listChildren" && (c.args as { parentId: number }).parentId === 2,
    );
    expect(dir2Calls.length).toBeGreaterThan(0);
    for (const c of dir2Calls) expect(c.requested).toBeLessThanOrEqual(MAX_PAGE_SIZE);
    expect(BIG_CHILDREN_PER_DIR).toBeGreaterThan(MAX_PAGE_SIZE);

    assertBounded(calls);
  });

  it("files grid: pages of ≤ page size, totals of 2M, DOM rows stay virtualized", async () => {
    const { backend, calls } = recordingBackend(createBigBackend());
    const user = userEvent.setup();
    renderApp(backend, `#/scans/${BIG_SCAN_ID}/files`);

    const grid = await screen.findByRole("grid", { name: "Files" });
    await within(grid).findAllByRole("row", { name: undefined });
    // Reported total is the full 2M-row count …
    expect(
      await screen.findByText(new RegExp(`of ${(BIG_TOTAL_ROWS - 1).toLocaleString()} matching`)),
    ).toBeVisible();
    // … but the grid holds one page and renders only the rows near the viewport.
    await waitFor(() => {
      const bodyRows = grid.querySelectorAll('[role="row"][data-index]');
      expect(bodyRows.length).toBeGreaterThan(5);
      expect(bodyRows.length).toBeLessThan(60);
    });
    expect(grid).toHaveAttribute("aria-rowcount", String(LIMITS.filesDefaultPageSize));

    // Paging asks for the next offset with the same bounded limit.
    await user.click(screen.getByRole("button", { name: "Next page" }));
    await waitFor(() => expect(screen.getByText(/^Page 2 of/)).toBeInTheDocument());
    const searches = calls.filter((c) => c.method === "searchNodes");
    expect(searches.length).toBeGreaterThanOrEqual(2);
    for (const c of searches) expect(c.requested).toBeLessThanOrEqual(LIMITS.filesDefaultPageSize);
    const withTotals = searches.filter(
      (c) => (c.args as { request: { includeTotals?: boolean } }).request.includeTotals,
    );
    const withoutTotals = searches.filter(
      (c) => !(c.args as { request: { includeTotals?: boolean } }).request.includeTotals,
    );
    expect(withTotals.length).toBe(1);
    expect(withoutTotals.length).toBeGreaterThanOrEqual(1);
    expect(window.location.hash).toContain("page=1");

    // Filtering resets to page 0 and re-requests totals once (server-side filter).
    const name = screen.getByRole("textbox", { name: "Name contains" });
    await user.type(name, "report{Enter}");
    await waitFor(() => expect(screen.getByText(/of 12,345 matching/)).toBeVisible());
    const filtered = calls.filter(
      (c) =>
        c.method === "searchNodes" &&
        (c.args as { request: { filter: { nameContains?: string } } }).request.filter
          .nameContains === "report",
    );
    expect(filtered.length).toBeGreaterThan(0);
    for (const c of filtered) {
      const req = (
        c.args as { request: { filter: { scope?: number | null; objectTypes?: string[] } } }
      ).request;
      // Whole scan: no scope CTE, files only (the cheap server path).
      expect(req.filter.scope).toBeUndefined();
      expect(req.filter.objectTypes).toEqual(["file"]);
      expect(c.requested).toBeLessThanOrEqual(LIMITS.filesDefaultPageSize);
    }
    expect(window.location.hash).toContain("q=report");

    // Column sort is a server request, not client-side sorting.
    // (The grid remounts when the filter changes, so re-query it.)
    const gridAfterFilter = screen.getByRole("grid", { name: "Files" });
    await user.click(within(gridAfterFilter).getByRole("button", { name: /Modified/ }));
    await waitFor(() =>
      expect(
        calls.some(
          (c) =>
            c.method === "searchNodes" &&
            (c.args as { request: { sort: { key: string } } }).request.sort.key === "modifiedAt",
        ),
      ).toBe(true),
    );

    assertBounded(calls);
  });

  it("treemap, extensions, age, owners and errors views stay within breakdown/page limits", async () => {
    const { backend, calls } = recordingBackend(createBigBackend());
    const user = userEvent.setup();
    renderApp(backend, `#/scans/${BIG_SCAN_ID}/treemap`);

    // Treemap: at most treemapTiles top-level tiles (+ "Other") and a handful of nested pages.
    // role="group", not "img": the tiles inside are real, focusable
    // role="button" controls, so the container can't claim them presentational.
    const svg = await screen.findByRole("group", { name: /Treemap of/ });
    await waitFor(() => expect(within(svg).getAllByRole("button").length).toBeGreaterThan(5));
    expect(within(svg).getAllByRole("button").length).toBeLessThanOrEqual(LIMITS.treemapTiles + 1);
    expect(screen.getAllByText(/Other \(80,160 more\)/).length).toBeGreaterThan(0);

    for (const [tab, marker] of [
      ["Extensions", /Top 60 extensions/],
      ["Age", /Files by last-modified age/],
      ["Owners", /Top 40 owners/],
      ["Errors", /450 errors/],
    ] as const) {
      await user.click(screen.getByRole("tab", { name: tab }));
      expect(await screen.findByText(marker)).toBeInTheDocument();
    }
    // Errors are paged (450 total, page 200) — the first page never asks for all.
    const errorCalls = calls.filter((c) => c.method === "getScanErrors");
    expect(errorCalls.length).toBeGreaterThan(0);
    for (const c of errorCalls) expect(c.requested).toBe(LIMITS.errorsPage);
    expect(screen.getByText(/^Page 1 of 3/)).toBeInTheDocument();

    assertBounded(calls);
    // Total rows shipped to the UI across every view is a tiny fraction of the 2M reported.
    const shipped = calls.reduce((n, c) => n + c.returned, 0);
    expect(shipped).toBeLessThan(5_000);
  });
});
