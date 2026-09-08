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
        { runId: "run-1", groupId: 10, items: [ref(1), ref(2)] },
        { runId: "run-1", groupId: 11, items: [ref(3)] },
        { runId: "run-1", groupId: 12, items: [ref(99)] },
        { runId: "run-1", groupId: 13, items: [] },
        {
          runId: "run-1",
          groupId: 14,
          items: [
            { scanId: "scan-other", nodeId: 1 },
            { scanId: "scan-other", nodeId: 2 },
          ],
        },
        { runId: "run-1", groupId: 15, items: [ref(1), ref(1)] },
      ],
    };
    const counts = new Map([
      ["run-1:10", 2],
      ["run-1:11", 3],
      ["run-1:12", 1],
      ["run-1:13", 0],
      ["run-1:14", 2],
      ["run-1:15", 2],
    ]);
    expect(fullySelectedGroups(plan, counts)).toBe(1);
    expect(fullySelectedGroups({ items: plan.items }, counts)).toBe(0);
  });

  it("counts two entries sharing the same groupId once, but keeps runs apart", () => {
    const plan: Pick<OperationPlan, "items" | "groups"> = {
      items: [ref(1), ref(2)],
      groups: [
        { runId: "run-1", groupId: 20, items: [ref(1)] },
        { runId: "run-1", groupId: 20, items: [ref(2)] },
      ],
    };
    expect(fullySelectedGroups(plan, new Map([["run-1:20", 1]]))).toBe(1);

    // The same groupId under two different runs counts once per run.
    const perRun: Pick<OperationPlan, "items" | "groups"> = {
      items: [ref(1), ref(2)],
      groups: [
        { runId: "run-1", groupId: 20, items: [ref(1)] },
        { runId: "run-2", groupId: 20, items: [ref(2)] },
      ],
    };
    expect(
      fullySelectedGroups(
        perRun,
        new Map([
          ["run-1:20", 1],
          ["run-2:20", 1],
        ]),
      ),
    ).toBe(2);
  });

  it("never counts a group whose key is missing from memberCounts", () => {
    const plan: Pick<OperationPlan, "items" | "groups"> = {
      items: [ref(1)],
      groups: [{ runId: "run-3", groupId: 30, items: [ref(1)] }],
    };
    expect(fullySelectedGroups(plan, new Map())).toBe(0);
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

/** Drive the simulated duplicate engine to a terminal state. */
async function runDuplicateRunToEnd(b: ReturnType<typeof mock>, runId: string) {
  for (let i = 0; i < 500; i += 1) {
    const run = await b.getDuplicateRun(runId);
    if (run.state !== "running") return run;
    b.tick();
  }
  throw new Error("mock duplicate run never finished");
}

/** A real mock duplicate run and its first confirmed group's members. */
async function realGroup(b: ReturnType<typeof mock>) {
  const started = await b.startDuplicateRun({
    config: {
      scopes: [{ scanId: "scan-completed-01", nodeId: null }],
      minSizeBytes: 1,
      fingerprint: true,
      verifyBytes: false,
      performancePreset: "balanced",
    },
  });
  await runDuplicateRunToEnd(b, started.runId);
  const groups = await b.getDuplicateGroups({
    runId: started.runId,
    page: { offset: 0, limit: 10 },
  });
  const group = groups.items[0];
  expect(group, "the seed scan produces at least one duplicate group").toBeDefined();
  const files = await b.getDuplicateGroupFiles({
    runId: started.runId,
    groupId: group!.groupId,
    page: { offset: 0, limit: 50 },
  });
  const members: OperationItemRef[] = files.items.map((f) => ({
    scanId: f.scanId,
    nodeId: f.nodeId,
  }));
  return {
    runId: started.runId,
    groupId: group!.groupId,
    memberCount: group!.memberCount,
    members,
  };
}

describe("mock preview", () => {
  it("warns when every copy in a group is selected, and stays silent otherwise", async () => {
    const backend = mock();
    const { runId, groupId, memberCount, members } = await realGroup(backend);
    expect(memberCount).toBe(members.length);

    const withGroups = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items: members,
      collisionPolicy: "skip",
      initiatedBy: "test",
      groups: [{ runId, groupId, items: members }],
    });
    expect(withGroups.warnings).toContain(everyCopySelectedWarning(1));

    // A client can no longer claim a count by lying about memberCount: only
    // some of the group's members selected means no warning.
    const partial = members.slice(0, -1);
    const withPartialGroup = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items: partial,
      collisionPolicy: "skip",
      initiatedBy: "test",
      groups: [{ runId, groupId, items: partial }],
    });
    expect(withPartialGroup.warnings.some((w) => w.startsWith("Every copy"))).toBe(false);

    const without = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items: members,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(without.warnings.some((w) => w.startsWith("Every copy"))).toBe(false);
    backend.dispose();
  });

  it("stays silent for a Copy, which never removes an original", async () => {
    const backend = mock();
    const { runId, groupId, members } = await realGroup(backend);

    const preview = await backend.previewOperation({
      kind: { kind: "copy", destination: "C:\\out" },
      items: members,
      collisionPolicy: "skip",
      initiatedBy: "test",
      groups: [{ runId, groupId, items: members }],
    });
    expect(preview.warnings.some((w) => w.startsWith("Every copy"))).toBe(false);
    backend.dispose();
  });

  it("refuses an unknown group, an unknown run, and a malformed run id", async () => {
    const backend = mock();
    const { runId, groupId, members } = await realGroup(backend);

    await expect(
      backend.previewOperation({
        kind: { kind: "permanentDelete" },
        items: members,
        collisionPolicy: "skip",
        initiatedBy: "test",
        groups: [{ runId, groupId: groupId + 999_999, items: members }],
      }),
    ).rejects.toMatchObject({
      error: { code: "DUPLICATE_GROUP_NOT_FOUND", message: "No such duplicate group in this run" },
    });

    await expect(
      backend.previewOperation({
        kind: { kind: "permanentDelete" },
        items: members,
        collisionPolicy: "skip",
        initiatedBy: "test",
        groups: [{ runId: "dup-nope", groupId, items: members }],
      }),
    ).rejects.toMatchObject({
      error: { code: "DUPLICATE_RUN_NOT_FOUND", message: "No such duplicate run" },
    });

    await expect(
      backend.previewOperation({
        kind: { kind: "permanentDelete" },
        items: members,
        collisionPolicy: "skip",
        initiatedBy: "test",
        groups: [{ runId: "../x", groupId, items: members }],
      }),
    ).rejects.toMatchObject({
      error: {
        code: "INVALID_DUPLICATE_RUN_ID",
        message: "Run id must be 1-64 ASCII alphanumeric, '-' or '_' characters",
      },
    });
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
      runId: "run-1",
      groupId: i,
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
      { runId: "run-1", groupId: 1, items: Array.from({ length: 10_001 }, (_, i) => ref(i)) },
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
