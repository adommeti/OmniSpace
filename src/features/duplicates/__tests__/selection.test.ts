import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import type { DuplicateFile } from "@/lib/tauri";

import {
  EMPTY_SELECTION,
  fileName,
  firstMember,
  isFullySelected,
  isSelected,
  parentDir,
  selectedInGroup,
  summarize,
  toItems,
  toPlanGroups,
  toggleMember,
  useDuplicateSelection,
} from "../selection";

function file(groupId: number, nodeId: number, scanId = "scan-a", size = 100): DuplicateFile {
  return {
    groupId,
    scanId,
    nodeId,
    displayPath: `C:\\data\\g${groupId}\\file-${nodeId}.bin`,
    size,
  };
}

describe("selection functions", () => {
  it("starts empty and toggles one member at a time", () => {
    const a = file(1, 10);
    const b = file(1, 11);
    expect(summarize(EMPTY_SELECTION)).toEqual({ count: 0, groups: 0, bytes: 0 });

    const one = toggleMember(EMPTY_SELECTION, a, 3);
    expect(isSelected(one, a)).toBe(true);
    expect(isSelected(one, b)).toBe(false);
    expect(selectedInGroup(one, 1)).toBe(1);

    const two = toggleMember(one, b, 3);
    expect(selectedInGroup(two, 1)).toBe(2);
    expect(toItems(two)).toEqual([
      { scanId: "scan-a", nodeId: 10 },
      { scanId: "scan-a", nodeId: 11 },
    ]);

    const back = toggleMember(two, a, 3);
    expect(isSelected(back, a)).toBe(false);
    expect(selectedInGroup(back, 1)).toBe(1);

    // Deselecting the last member drops the group entirely.
    expect(toggleMember(back, b, 3).size).toBe(0);
    // Inputs are never mutated.
    expect(isSelected(one, b)).toBe(false);
  });

  it("guards against a zero member count reporting full selection", () => {
    expect(isFullySelected(toggleMember(EMPTY_SELECTION, file(1, 1), 0), 1)).toBe(false);
  });

  it("keys members by scan and node so equal node ids in different scans stay apart", () => {
    const x = file(2, 5, "scan-a");
    const y = file(2, 5, "scan-b");
    const both = toggleMember(toggleMember(EMPTY_SELECTION, x, 2), y, 2);
    expect(selectedInGroup(both, 2)).toBe(2);
    expect(isFullySelected(both, 2)).toBe(true);
  });

  it("summarises count, groups and bytes across groups", () => {
    expect(firstMember(EMPTY_SELECTION)).toBeUndefined();
    const sel = toggleMember(
      toggleMember(toggleMember(EMPTY_SELECTION, file(1, 1, "s", 10), 2), file(1, 2, "s", 10), 2),
      file(7, 3, "s", 5),
      4,
    );
    expect(summarize(sel)).toEqual({ count: 3, groups: 2, bytes: 25 });
    expect(firstMember(sel)?.nodeId).toBe(1);
    expect(isFullySelected(sel, 1)).toBe(true);
    expect(isFullySelected(sel, 7)).toBe(false);
    expect(isFullySelected(sel, 99)).toBe(false);
    expect(toPlanGroups(sel, "run-1")).toEqual([
      {
        runId: "run-1",
        groupId: 1,
        items: [
          { scanId: "s", nodeId: 1 },
          { scanId: "s", nodeId: 2 },
        ],
      },
      { runId: "run-1", groupId: 7, items: [{ scanId: "s", nodeId: 3 }] },
    ]);
  });

  it("derives a display name from either path separator", () => {
    expect(fileName("C:\\data\\a\\report.pdf")).toBe("report.pdf");
    expect(fileName("/srv/share/report.pdf")).toBe("report.pdf");
    expect(fileName("report.pdf")).toBe("report.pdf");
  });

  it("parentDir is everything before the last separator", () => {
    expect(parentDir("C:\\data\\a\\report.pdf")).toBe("C:\\data\\a");
    expect(parentDir("/srv/share/report.pdf")).toBe("/srv/share");
    expect(parentDir("report.pdf")).toBe("");
  });
});

describe("useDuplicateSelection", () => {
  it("is scoped to the run: switching runs clears it, switching back does not restore it", () => {
    const { result, rerender } = renderHook(({ runId }) => useDuplicateSelection(runId), {
      initialProps: { runId: "run-1" as string | null },
    });
    act(() => result.current.toggle(file(1, 10), 2));
    expect(summarize(result.current.selection).count).toBe(1);

    rerender({ runId: "run-2" });
    expect(summarize(result.current.selection).count).toBe(0);

    rerender({ runId: "run-1" });
    expect(summarize(result.current.selection).count).toBe(0);

    act(() => result.current.toggle(file(1, 10), 2));
    act(() => result.current.clear());
    expect(result.current.selection).toBe(EMPTY_SELECTION);
  });

  it("treats a transient null runId as no run, not another run", () => {
    const { result, rerender } = renderHook(({ runId }) => useDuplicateSelection(runId), {
      initialProps: { runId: "run-1" as string | null },
    });
    act(() => result.current.toggle(file(1, 10), 2));
    expect(summarize(result.current.selection).count).toBe(1);

    rerender({ runId: null });
    expect(summarize(result.current.selection).count).toBe(0);

    rerender({ runId: "run-1" });
    expect(summarize(result.current.selection).count).toBe(1);
  });
});
