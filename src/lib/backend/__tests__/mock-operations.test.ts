import { describe, expect, it } from "vitest";

import { createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import type { OperationItemRef, OperationPlan } from "@/lib/tauri";

const NOW = new Date("2026-08-16T10:00:00Z");

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
  });
}

/** A handful of real node ids from the seeded mock scan. */
async function selection(
  backend: ReturnType<typeof mock>,
  count = 3,
): Promise<{ scanId: string; items: OperationItemRef[] }> {
  const scans = await backend.listScans();
  const scan = scans.find((s) => s.state === "completed" || s.state === "completedWithErrors");
  if (!scan) throw new Error("the seed has no finished scan");
  const largest = await backend.getLargestFiles({ scanId: scan.scanId, limit: 50 });
  const files = largest.items.filter((n) => n.node.objectType === "file").slice(0, count);
  expect(files.length).toBeGreaterThan(0);
  return {
    scanId: scan.scanId,
    items: files.map((n) => ({ scanId: scan.scanId, nodeId: n.node.nodeId })),
  };
}

function plan(items: OperationItemRef[], overrides: Partial<OperationPlan> = {}): OperationPlan {
  return {
    kind: { kind: "copy", destination: "D:\\out" },
    items,
    collisionPolicy: "skip",
    initiatedBy: "test",
    ...overrides,
  };
}

async function finish(backend: ReturnType<typeof mock>, operationId: string) {
  for (let i = 0; i < 500; i += 1) {
    const record = await backend.getOperation(operationId);
    if (record.state !== "running") return record;
    backend.tick(1);
  }
  throw new Error("operation never finished");
}

describe("mock operations engine", () => {
  it("previews without starting anything", async () => {
    const backend = mock();
    const { items } = await selection(backend);

    const preview = await backend.previewOperation(plan(items));
    expect(preview.itemCount).toBe(items.length);
    expect(preview.destination).toBe("D:\\out");
    expect(preview.recoverability).toBe("nothingRemoved");
    // A preview is a question: no journal entry exists yet.
    expect(await backend.listOperations()).toEqual([]);
    backend.dispose();
  });

  it("refuses to run a plan that was never previewed, and refuses a second run", async () => {
    const backend = mock();
    const { items } = await selection(backend);

    await expect(backend.executeOperation("op-nope")).rejects.toMatchObject({
      error: { code: "OPERATION_NOT_PREVIEWED" },
    });

    const preview = await backend.previewOperation(plan(items));
    await backend.executeOperation(preview.operationId);
    await finish(backend, preview.operationId);
    await expect(backend.executeOperation(preview.operationId)).rejects.toMatchObject({
      error: { code: "OPERATION_NOT_PREVIEWED" },
    });
    backend.dispose();
  });

  it("journals every item and never leaves one pending", async () => {
    const backend = mock();
    const { items } = await selection(backend, 5);
    const preview = await backend.previewOperation(plan(items));
    await backend.executeOperation(preview.operationId);
    const record = await finish(backend, preview.operationId);

    expect(record.processedItems).toBe(record.totalItems);
    expect(record.succeeded + record.skipped + record.failed).toBe(record.totalItems);

    const page = await backend.getOperationItems({
      operationId: preview.operationId,
      page: { offset: 0, limit: 100 },
    });
    expect(page.total).toBe(items.length);
    expect(page.items.every((i) => i.outcome !== "pending")).toBe(true);
    backend.dispose();
  });

  it("marks the scans it changed as out of date", async () => {
    const backend = mock();
    const { scanId, items } = await selection(backend, 2);
    const before = (await backend.listScans()).find((s) => s.scanId === scanId);
    expect(before?.staleAt).toBeUndefined();

    const preview = await backend.previewOperation(
      plan(items, { kind: { kind: "permanentDelete" } }),
    );
    expect(preview.recoverability).toBe("notRecoverable");
    expect(preview.warnings.join(" ")).toMatch(/cannot be restored/i);
    await backend.executeOperation(preview.operationId);
    const record = await finish(backend, preview.operationId);

    const after = (await backend.listScans()).find((s) => s.scanId === scanId);
    if (record.succeeded > 0) {
      expect(after?.staleAt).toBeDefined();
    }
    backend.dispose();
  });

  it("records what a cancelled batch never reached", async () => {
    const backend = mock();
    const { items } = await selection(backend, 5);
    const preview = await backend.previewOperation(plan(items));
    await backend.executeOperation(preview.operationId);
    await backend.cancelOperation(preview.operationId);
    const record = await finish(backend, preview.operationId);

    expect(record.state).toBe("cancelled");
    const page = await backend.getOperationItems({
      operationId: preview.operationId,
      page: { offset: 0, limit: 100 },
    });
    expect(page.items.every((i) => i.outcome !== "pending")).toBe(true);
    expect(page.items.some((i) => i.issue === "cancelled")).toBe(true);
    backend.dispose();
  });

  it("refuses an empty selection and a multi-item rename", async () => {
    const backend = mock();
    const { items } = await selection(backend, 2);

    await expect(backend.previewOperation(plan([]))).rejects.toMatchObject({
      error: { code: "NO_OPERATION_ITEMS" },
    });
    await expect(
      backend.previewOperation(plan(items, { kind: { kind: "rename", newName: "x.txt" } })),
    ).rejects.toMatchObject({ error: { code: "RENAME_NEEDS_ONE_ITEM" } });
    backend.dispose();
  });

  it("keeps the journal after a run and can drop an entry without touching files", async () => {
    const backend = mock();
    const { items } = await selection(backend, 2);
    const preview = await backend.previewOperation(plan(items));
    await backend.executeOperation(preview.operationId);
    await finish(backend, preview.operationId);

    expect((await backend.listOperations()).map((o) => o.operationId)).toEqual([
      preview.operationId,
    ]);
    await backend.deleteOperation(preview.operationId);
    expect(await backend.listOperations()).toEqual([]);
    backend.dispose();
  });
});
