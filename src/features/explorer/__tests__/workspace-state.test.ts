import { describe, expect, it } from "vitest";

import { hashForRoute, routeFromHash } from "@/app/routes";

import {
  DEFAULT_WORKSPACE_STATE,
  countActiveFilters,
  routeParamsFromWorkspaceState,
  toNodeFilter,
  workspaceStateFromRoute,
  type WorkspaceState,
} from "../workspace-state";

describe("workspace state ⇄ route params", () => {
  it("round-trips every restorable field through the hash", () => {
    const state: WorkspaceState = {
      view: "files",
      scopeId: 4242,
      sizeMode: "allocated",
      filter: {
        nameContains: "report q",
        extensions: ["jpg", "", "mp4"],
        ownerSids: ["S-1-5-21-1-1-1-1001"],
        minLogicalSize: 1_048_576,
        olderThanDays: 365,
        newerThanDays: 730,
        objectTypes: ["file"],
        hasErrors: true,
      },
      sort: { key: "modifiedAt", direction: "asc" },
      page: 3,
      olderThanDays: 200,
      staleAfterDays: 90,
    };
    const params = routeParamsFromWorkspaceState(state);
    const hash = hashForRoute({ id: "scans", scanId: "scan-1", view: state.view, params });
    expect(hash).toMatch(/^#\/scans\/scan-1\/files\?/);
    const route = routeFromHash(hash);
    expect(route.scanId).toBe("scan-1");
    expect(workspaceStateFromRoute(route.view, route.params)).toEqual(state);
  });

  it("omits defaults so plain routes stay short", () => {
    expect(routeParamsFromWorkspaceState(DEFAULT_WORKSPACE_STATE)).toBeUndefined();
    expect(workspaceStateFromRoute(undefined, undefined)).toEqual(DEFAULT_WORKSPACE_STATE);
  });

  it("falls back per field on malformed or hostile params", () => {
    const state = workspaceStateFromRoute("age", {
      scope: "-5",
      size: "bogus",
      ext: "jpg,../../etc,mp4,<script>",
      owner: "S-1-5-21-1,not-a-sid",
      min: "abc",
      older: "999999999",
      sort: "drop table",
      dir: "sideways",
      page: "-1",
      olderThan: "0",
      types: "file,unicorn",
    });
    expect(state.view).toBe("age");
    expect(state.scopeId).toBeNull();
    expect(state.sizeMode).toBe("logical");
    expect(state.filter.extensions).toEqual(["jpg", "mp4"]);
    expect(state.filter.ownerSids).toEqual(["S-1-5-21-1"]);
    expect(state.filter.minLogicalSize).toBeUndefined();
    expect(state.filter.olderThanDays).toBeUndefined();
    expect(state.filter.objectTypes).toEqual(["file"]);
    expect(state.sort).toEqual({ key: "logicalSize", direction: "desc" });
    expect(state.page).toBe(0);
    expect(state.olderThanDays).toBe(DEFAULT_WORKSPACE_STATE.olderThanDays);
  });

  it("maps the UI filter onto a server-side NodeFilter with the scope", () => {
    const now = 1_700_000_000_000;
    const filter = toNodeFilter(
      {
        nameContains: "x",
        olderThanDays: 10,
        newerThanDays: 20,
        extensions: [""],
        hasErrors: false,
      },
      77,
      now,
    );
    expect(filter).toEqual({
      scope: 77,
      nameContains: "x",
      extensions: [""],
      modifiedBefore: now - 10 * 86_400_000,
      modifiedAfter: now - 20 * 86_400_000,
      objectTypes: ["file"],
      hasErrors: false,
    });
    // Whole scan → no scope; files only unless the user widened the type filter.
    expect(toNodeFilter({}, null, now)).toEqual({ objectTypes: ["file"] });
    expect(toNodeFilter({ objectTypes: ["file", "directory"] }, null, now)).toEqual({
      objectTypes: ["file", "directory"],
    });
    expect(countActiveFilters({ nameContains: "", extensions: [], hasErrors: true })).toBe(1);
  });
});
