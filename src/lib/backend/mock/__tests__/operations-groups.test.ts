import { describe, expect, it } from "vitest";

import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import type { OperationItemRef, OperationPlan } from "@/lib/tauri";
import { everyCopySelectedWarning, fullySelectedGroups } from "@/lib/tauri";

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
  });
}

const ref = (nodeId: number): OperationItemRef => ({ scanId: "scan-completed-01", nodeId });

describe("fullySelectedGroups", () => {
  it("counts only groups whose every member is in the plan", () => {
    const plan: Pick<OperationPlan, "items" | "groups"> = {
      items: [ref(1), ref(2), ref(3)],
      groups: [
        { groupId: 10, memberCount: 2, items: [ref(1), ref(2)] },
        { groupId: 11, memberCount: 3, items: [ref(3)] },
        { groupId: 12, memberCount: 1, items: [ref(99)] },
        { groupId: 13, memberCount: 0, items: [] },
        {
          groupId: 14,
          memberCount: 2,
          items: [
            { scanId: "scan-other", nodeId: 1 },
            { scanId: "scan-other", nodeId: 2 },
          ],
        },
        { groupId: 15, memberCount: 2, items: [ref(1), ref(1)] },
      ],
    };
    expect(fullySelectedGroups(plan)).toBe(1);
    expect(fullySelectedGroups({ items: plan.items })).toBe(0);
  });

  it("counts two entries sharing the same groupId once", () => {
    const plan: Pick<OperationPlan, "items" | "groups"> = {
      items: [ref(1), ref(2)],
      groups: [
        { groupId: 20, memberCount: 1, items: [ref(1)] },
        { groupId: 20, memberCount: 1, items: [ref(2)] },
      ],
    };
    expect(fullySelectedGroups(plan)).toBe(1);
  });

  // Rust twin: every_copy_warning_matches_the_mock_word_for_word in
  // src-tauri/src/operations/service.rs.
  it("words the warning like the Rust service", () => {
    expect(everyCopySelectedWarning(1)).toBe(
      "Every copy in 1 duplicate group is selected. Nothing of those files would stay where it is.",
    );
    expect(everyCopySelectedWarning(2)).toBe(
      "Every copy in 2 duplicate groups is selected. Nothing of those files would stay where it is.",
    );
  });
});

describe("mock preview", () => {
  it("warns when every copy in a group is selected, and stays silent otherwise", async () => {
    const backend = mock();
    const scan = await backend.getScan("scan-completed-01");
    const largest = await backend.getLargestFiles({ scanId: scan.scanId, limit: 50 });
    const files = largest.items.filter((n) => n.node.objectType === "file").slice(0, 2);
    expect(files.length).toBe(2);
    const items = files.map((f) => ({ scanId: scan.scanId, nodeId: f.node.nodeId }));

    const withGroups = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
      groups: [{ groupId: 1, memberCount: 2, items }],
    });
    expect(withGroups.warnings).toContain(everyCopySelectedWarning(1));

    const without = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(without.warnings.some((w) => w.startsWith("Every copy"))).toBe(false);
    backend.dispose();
  });

  it("stays silent for a Copy, which never removes an original", async () => {
    const backend = mock();
    const scan = await backend.getScan("scan-completed-01");
    const largest = await backend.getLargestFiles({ scanId: scan.scanId, limit: 50 });
    const files = largest.items.filter((n) => n.node.objectType === "file").slice(0, 2);
    expect(files.length).toBe(2);
    const items = files.map((f) => ({ scanId: scan.scanId, nodeId: f.node.nodeId }));

    const preview = await backend.previewOperation({
      kind: { kind: "copy", destination: "C:\\out" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
      groups: [{ groupId: 1, memberCount: 2, items }],
    });
    expect(preview.warnings.some((w) => w.startsWith("Every copy"))).toBe(false);
    backend.dispose();
  });

  it("refuses to quarantine something already inside the quarantine root", async () => {
    const backend = mock();
    const scan = await backend.getScan("scan-completed-01");
    const largest = await backend.getLargestFiles({ scanId: scan.scanId, limit: 50 });
    const file = largest.items.find((n) => n.node.objectType === "file");
    if (!file) throw new Error("fixture has no files");
    const items = [{ scanId: scan.scanId, nodeId: file.node.nodeId }];
    const parent = file.node.displayPath.replace(/\\[^\\]+$/, "");

    const already = await backend.previewOperation({
      kind: { kind: "quarantine", quarantineRoot: parent },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(already.unsupported).toBe(1);
    expect(already.items[0]?.issue).toBe("unsupported");
    expect(already.warnings).toContain("1 item(s) cannot take part in this operation");

    const elsewhere = await backend.previewOperation({
      kind: { kind: "quarantine", quarantineRoot: "C:\\.omnispace-quarantine" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(elsewhere.unsupported).toBe(0);
    backend.dispose();
  });

  it("refuses to recycle a mapped drive, and stays silent for a local one", async () => {
    const backend = mock();
    const cancelled = await backend.getScan("scan-cancelled-01");
    const largest = await backend.getLargestFiles({ scanId: cancelled.scanId, limit: 5 });
    const items = largest.items.map((n) => ({ scanId: cancelled.scanId, nodeId: n.node.nodeId }));
    expect(items.length).toBeGreaterThan(0);

    const mapped = await backend.previewOperation({
      kind: { kind: "recycle" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(mapped.unsupported).toBe(items.length);
    for (const item of mapped.items) expect(item.issue).toBe("unsupported");
    expect(mapped.network).toBe(false);
    expect(mapped.warnings.some((w) => w.startsWith("Network locations"))).toBe(false);
    expect(mapped.warnings).toContain(`${items.length} item(s) cannot take part in this operation`);

    const completed = await backend.getScan("scan-completed-01");
    const localFiles = (
      await backend.getLargestFiles({ scanId: completed.scanId, limit: 5 })
    ).items.map((n) => ({ scanId: completed.scanId, nodeId: n.node.nodeId }));
    const local = await backend.previewOperation({
      kind: { kind: "recycle" },
      items: localFiles,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(local.unsupported).toBe(0);
    backend.dispose();
  });

  it("counts a UNC scan as network for recycle, both for items and for a destination", async () => {
    const backend = mock();
    const errors = await backend.getScan("scan-errors-01");
    const largest = await backend.getLargestFiles({ scanId: errors.scanId, limit: 5 });
    const items = largest.items.map((n) => ({ scanId: errors.scanId, nodeId: n.node.nodeId }));
    expect(items.length).toBeGreaterThan(0);

    const preview = await backend.previewOperation({
      kind: { kind: "recycle" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(preview.unsupported).toBe(items.length);
    expect(preview.network).toBe(true);
    expect(
      preview.warnings.includes(
        "Network locations have no Recycle Bin; those items will be refused rather than deleted.",
      ),
    ).toBe(true);

    const completed = await backend.getScan("scan-completed-01");
    const localFiles = (
      await backend.getLargestFiles({ scanId: completed.scanId, limit: 5 })
    ).items.map((n) => ({ scanId: completed.scanId, nodeId: n.node.nodeId }));
    const toShare = await backend.previewOperation({
      kind: { kind: "copy", destination: "\\\\fs01\\eng\\out" },
      items: localFiles,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(toShare.network).toBe(true);
    backend.dispose();
  });

  it("refuses a group payload past the cap, like the Rust service", async () => {
    const backend = mock();
    const scan = await backend.getScan("scan-completed-01");
    const largest = await backend.getLargestFiles({ scanId: scan.scanId, limit: 50 });
    const files = largest.items.filter((n) => n.node.objectType === "file").slice(0, 1);
    const items = files.map((f) => ({ scanId: scan.scanId, nodeId: f.node.nodeId }));

    const tooManyGroups = Array.from({ length: 10_001 }, (_, i) => ({
      groupId: i,
      memberCount: 1,
      items: [],
    }));
    await expect(
      backend.previewOperation({
        kind: { kind: "permanentDelete" },
        items,
        collisionPolicy: "skip",
        initiatedBy: "test",
        groups: tooManyGroups,
      }),
    ).rejects.toMatchObject({ error: { code: "TOO_MANY_OPERATION_GROUPS" } });

    const tooManyRefs = [
      { groupId: 1, memberCount: 10_001, items: Array.from({ length: 10_001 }, (_, i) => ref(i)) },
    ];
    await expect(
      backend.previewOperation({
        kind: { kind: "permanentDelete" },
        items,
        collisionPolicy: "skip",
        initiatedBy: "test",
        groups: tooManyRefs,
      }),
    ).rejects.toMatchObject({ error: { code: "TOO_MANY_OPERATION_GROUPS" } });
    backend.dispose();
  });
});
