import { screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { installMatchMedia } from "@/test/match-media";

import { recordingBackend, renderApp, stubGridViewport } from "./helpers";

function seededBackend() {
  return recordingBackend(
    createMockBackend({
      tickMs: null,
      latencyMs: 0,
      storage: memoryStorage(),
      now: () => MOCK_NOW,
    }),
  );
}

describe("scan workspace (mock backend, seeded scans)", () => {
  let restore: () => void;
  beforeEach(() => {
    restore = stubGridViewport(600);
  });
  afterEach(() => restore());

  it("docks the tree at 1920px and moves it into a drawer at 1024px", async () => {
    installMatchMedia(1920);
    const { backend } = seededBackend();
    const { unmount } = renderApp(backend, "#/scans/scan-completed-01");
    await screen.findByRole("tree", { name: "Folder tree" });
    expect(screen.getByTestId("tree-pane")).toHaveAttribute("data-mode", "inline");
    expect(screen.queryByRole("button", { name: "Show folder tree" })).not.toBeInTheDocument();
    unmount();

    installMatchMedia(1024);
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01/files");
    await screen.findByRole("grid", { name: "Files" });
    expect(screen.queryByTestId("tree-pane")).not.toBeInTheDocument();
    // Lower-priority columns are dropped at narrow widths (owner, extension).
    const grid = screen.getByRole("grid", { name: "Files" });
    expect(within(grid).queryByRole("columnheader", { name: /Owner/ })).not.toBeInTheDocument();
    expect(within(grid).getByRole("columnheader", { name: /Path/ })).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Show folder tree" }));
    const dialog = await screen.findByRole("dialog", { name: "Folder tree" });
    expect(within(dialog).getByTestId("tree-pane")).toHaveAttribute("data-mode", "drawer");
    await within(dialog).findByRole("tree", { name: "Folder tree" });
  });

  it("tree keyboard navigation expands lazily and selecting a folder scopes the workspace", async () => {
    installMatchMedia(1920);
    const { backend, calls } = seededBackend();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01");
    const tree = await screen.findByRole("tree", { name: "Folder tree" });
    const root = await within(tree).findByRole("treeitem", { name: /^C:\\/ });
    expect(root).toHaveAttribute("aria-expanded", "true");
    const items = await within(tree).findAllByRole("treeitem");
    expect(items.length).toBeGreaterThan(5);
    const first = items[1]!;
    const firstFolder =
      first.getAttribute("aria-expanded") !== null
        ? first
        : items.find((i, idx) => idx > 0 && i.getAttribute("aria-expanded") !== null)!;
    firstFolder.focus();
    await user.keyboard("{ArrowRight}");
    expect(firstFolder).toHaveAttribute("aria-expanded", "true");
    const childId = Number(firstFolder.dataset.nodeId);
    await waitFor(() =>
      expect(
        calls.some(
          (c) =>
            c.method === "listChildren" && (c.args as { parentId: number }).parentId === childId,
        ),
      ).toBe(true),
    );
    await user.keyboard("{ArrowLeft}");
    expect(firstFolder).toHaveAttribute("aria-expanded", "false");
    await user.keyboard("{Enter}");
    // Scope changed: URL carries it, breadcrumb shows the folder, summary re-queried for that node.
    await waitFor(() => expect(window.location.hash).toContain(`scope=${childId}`));
    const crumb = screen.getByRole("navigation", { name: "Scope" });
    await within(crumb).findByText(firstFolder.getAttribute("title")!.split("\\").pop()!);
    await waitFor(() =>
      expect(
        calls.some(
          (c) =>
            c.method === "getScopeSummary" && (c.args as { nodeId: number }).nodeId === childId,
        ),
      ).toBe(true),
    );
    // Breadcrumb home returns to the whole scan.
    await user.click(within(crumb).getByRole("button", { name: /C: System volume/ }));
    await waitFor(() => expect(window.location.hash).not.toContain("scope="));
  });

  it("restores scope/view/size from the URL and the size toggle changes what is requested", async () => {
    installMatchMedia(1920);
    const { backend, calls } = seededBackend();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01/treemap?scope=2&size=allocated");
    // role="group" (not "img"): the treemap's tiles are real, focusable
    // role="button" controls, not presentational children of an image.
    await screen.findByRole("group", { name: /Treemap/ });
    expect(screen.getByRole("tab", { name: "Treemap" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("radio", { name: "Allocated" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    // Ancestry of node 2 resolves the breadcrumb and expands the path in the tree.
    await waitFor(() => expect(calls.some((c) => c.method === "getNodeAncestry")).toBe(true));
    const crumb = screen.getByRole("navigation", { name: "Scope" });
    await waitFor(() =>
      expect(within(crumb).getAllByRole("button").length).toBeGreaterThanOrEqual(2),
    );
    // Allocated mode requests allocated-sorted children.
    await waitFor(() =>
      expect(
        calls.some(
          (c) =>
            c.method === "listChildren" &&
            (c.args as { sort: { key: string } }).sort.key === "allocatedSize",
        ),
      ).toBe(true),
    );
    await user.click(screen.getByRole("radio", { name: "Logical" }));
    await waitFor(() => expect(window.location.hash).not.toContain("size=allocated"));
    await waitFor(() =>
      expect(
        calls.some(
          (c) =>
            c.method === "listChildren" &&
            (c.args as { sort: { key: string } }).sort.key === "logicalSize",
        ),
      ).toBe(true),
    );
  });

  it("drills from an extension into the files grid with a server-side filter", async () => {
    installMatchMedia(1920);
    const { backend, calls } = seededBackend();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01/extensions");
    const list = await screen.findByRole("list", { name: "Extensions" });
    const rows = await within(list).findAllByRole("button");
    expect(rows.length).toBeLessThanOrEqual(60);
    const first = rows[0]!;
    const ext = first.getAttribute("aria-label")!.match(/^\.?([^:]+):/)![1]!;
    await user.click(first);
    expect(await screen.findByRole("grid", { name: "Files" })).toBeInTheDocument();
    expect(window.location.hash).toMatch(/\/files\?/);
    expect(window.location.hash).toContain("ext=");
    await waitFor(() =>
      expect(
        calls.some((c) => {
          if (c.method !== "searchNodes") return false;
          const f = (c.args as { request: { filter: { extensions?: string[] } } }).request.filter;
          return (
            f.extensions?.length === 1 &&
            (f.extensions[0] === ext || (ext === "(no extension)" && f.extensions[0] === ""))
          );
        }),
      ).toBe(true),
    );
    // Rows in the grid all carry that extension (server filtered; the UI trusts the page).
    await waitFor(() => expect(screen.getByText(/of [\d,]+ matching/)).toBeVisible());
    // Clearing the filter is one click.
    await user.click(screen.getByRole("button", { name: /Clear 2 filters/ }));
    await waitFor(() => expect(window.location.hash).not.toContain("ext="));
  });

  it("files grid keyboard selection: Space toggles, Shift+Arrow extends, Escape clears", async () => {
    installMatchMedia(1920);
    const { backend } = seededBackend();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01/files");
    const grid = await screen.findByRole("grid", { name: "Files" });
    await waitFor(() =>
      expect(grid.querySelectorAll('[role="row"][data-index]').length).toBeGreaterThan(3),
    );
    const firstRow = grid.querySelector<HTMLElement>('[role="row"][data-index="0"]')!;
    firstRow.focus();
    await user.keyboard(" ");
    expect(firstRow).toHaveAttribute("aria-selected", "true");
    expect(await screen.findByText(/1 selected/)).toBeInTheDocument();
    await user.keyboard("{Shift>}{ArrowDown}{ArrowDown}{/Shift}");
    await waitFor(() => expect(screen.getByText(/3 selected/)).toBeInTheDocument());
    await user.keyboard("{Escape}");
    await waitFor(() => expect(screen.queryByText(/selected/)).not.toBeInTheDocument());
    // Column chooser toggles an optional column on and it persists as a preference.
    await user.click(screen.getByLabelText("Choose columns"));
    await user.click(screen.getByRole("checkbox", { name: "Show column Created" }));
    expect(within(grid).getByRole("columnheader", { name: /Created/ })).toBeInTheDocument();
    expect(window.localStorage.getItem("omnispace.files.columns.v1")).toContain('"createdAt":true');
  });

  it("tree roving tabIndex follows the last-focused node, not the workspace scope", async () => {
    installMatchMedia(1920);
    const { backend } = seededBackend();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-completed-01");
    const tree = await screen.findByRole("tree", { name: "Folder tree" });
    const root = await within(tree).findByRole("treeitem", { name: /^C:\\/ });
    // Before any arrow-key navigation the roving stop falls back to the
    // scoped node (root, since nothing is drilled into yet).
    expect(root).toHaveAttribute("tabindex", "0");
    root.focus();
    await user.keyboard("{ArrowDown}");
    const items = within(tree).getAllByRole("treeitem");
    const second = items[1]!;
    expect(second).toHaveFocus();
    // The workspace scope never changed (no Enter/click happened)...
    expect(window.location.hash).not.toContain("scope=");
    // ...but the roving tabIndex moved off the still-scoped root and onto
    // wherever arrow-key navigation actually left focus. Before the fix this
    // was derived from the scope, so `root` would still read tabindex="0"
    // here and `second` would still read "-1".
    expect(root).toHaveAttribute("tabindex", "-1");
    expect(second).toHaveAttribute("tabindex", "0");
  });

  it("files grid keyboard selection: Shift+Home and Shift+End extend to the page edges", async () => {
    installMatchMedia(1920);
    const { backend } = seededBackend();
    const user = userEvent.setup();
    // A tall stub keeps every row on the page mounted at once. Home/End land
    // on rows the virtualizer would otherwise have to scroll into view first
    // (a real, working mechanic - just not one this test is about), so
    // sizing it out of the way lets the assertions below target the range
    // selection itself instead of racing the virtualizer's own scroll timing.
    const restoreTallViewport = stubGridViewport(500 * 40);
    try {
      renderApp(backend, "#/scans/scan-completed-01/files");
      const grid = await screen.findByRole("grid", { name: "Files" });
      await waitFor(() =>
        expect(grid.querySelectorAll('[role="row"][data-index]').length).toBeGreaterThan(5),
      );
      const total = Number(grid.getAttribute("aria-rowcount"));
      expect(total).toBeGreaterThan(5);
      await waitFor(() =>
        expect(grid.querySelectorAll('[role="row"][data-index]').length).toBe(total),
      );

      const anchorIndex = 2;
      const anchorRow = grid.querySelector<HTMLElement>(
        `[role="row"][data-index="${anchorIndex}"]`,
      )!;
      anchorRow.focus();
      await user.keyboard(" ");
      expect(anchorRow).toHaveAttribute("aria-selected", "true");

      // Shift+Home extends the anchor up to row 0 (rows 0..anchorIndex).
      await user.keyboard("{Shift>}{Home}{/Shift}");
      await waitFor(() =>
        expect(screen.getByText(new RegExp(`${anchorIndex + 1} selected`))).toBeInTheDocument(),
      );
      const firstRow = grid.querySelector<HTMLElement>('[role="row"][data-index="0"]')!;
      expect(firstRow).toHaveAttribute("aria-selected", "true");
      expect(firstRow).toHaveFocus();

      // Shift+End extends from the same anchor (unchanged by Shift+Home) down
      // to the last row of the page (rows anchorIndex..total-1).
      await user.keyboard("{Shift>}{End}{/Shift}");
      const expectedEndCount = total - anchorIndex;
      await waitFor(() =>
        expect(screen.getByText(new RegExp(`${expectedEndCount} selected`))).toBeInTheDocument(),
      );
      const lastRow = grid.querySelector<HTMLElement>(`[role="row"][data-index="${total - 1}"]`)!;
      expect(lastRow).toHaveAttribute("aria-selected", "true");
      expect(lastRow).toHaveFocus();
    } finally {
      restoreTallViewport();
    }
  });

  it("errors view lists preserved scan errors and opens the affected folder", async () => {
    installMatchMedia(1920);
    const { backend } = seededBackend();
    const user = userEvent.setup();
    renderApp(backend, "#/scans/scan-errors-01/errors");
    expect(await screen.findByText(/2,318 errors/)).toBeInTheDocument();
    const table = screen.getByRole("table");
    const rows = within(table).getAllByRole("row");
    expect(rows.length).toBeLessThanOrEqual(201);
    await user.click(within(table).getAllByRole("button", { name: "Open" })[0]!);
    await waitFor(() => expect(window.location.hash).toContain("scope="));
  });

  it("running scans show provisional data; failed scans without results show no workspace", async () => {
    installMatchMedia(1920);
    const { backend } = seededBackend();
    const { unmount } = renderApp(backend, "#/scans/scan-running-01");
    await screen.findByRole("tree", { name: "Folder tree" });
    expect((await screen.findAllByText("provisional")).length).toBeGreaterThan(0);
    unmount();
    renderApp(backend, "#/scans/scan-failed-01");
    expect(await screen.findByText("No results were stored")).toBeInTheDocument();
    expect(screen.queryByTestId("scan-workspace")).not.toBeInTheDocument();
  });
});
