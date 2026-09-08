import { describe, expect, it } from "vitest";

import { createMockBackend } from "@/lib/backend";
import { MockOperationEngine } from "@/lib/backend/mock/operations";
import type { MockOperationSource } from "@/lib/backend/mock/operations";
import { memoryStorage } from "@/lib/backend/mock/storage";
import type { OperationItemRef, OperationPlan, ScanOptions } from "@/lib/tauri";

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
    // The mock impersonates the Windows product, so it reports the Windows
    // revalidation strength (issue #10) rather than the dev machine's.
    expect(preview.revalidation).toBe("fileIdentity");
    // A preview is a question: no journal entry exists yet.
    expect(await backend.listOperations()).toEqual([]);
    backend.dispose();
  });

  it("downgrades the revalidation strength for a Quick-profile scan (issue #10)", async () => {
    const backend = mock();
    const quickOptions: ScanOptions = {
      profile: "quick",
      collectOwner: false,
      collectAllocatedSize: false,
      collectReparseMetadata: false,
      collectFileIdentity: false,
      reparsePolicy: "never",
      performancePreset: "balanced",
      exclusions: [],
    };
    const started = await backend.startScans({
      targets: [{ displayPath: "C:\\", targetKind: "localVolume", saveLocation: false }],
      options: quickOptions,
    });
    const [scan] = started.started;
    if (!scan) throw new Error("expected a scan to start");
    for (let i = 0; i < 200; i += 1) {
      if ((await backend.getScan(scan.scanId)).state !== "running") break;
      backend.tick(1);
    }
    expect((await backend.getScan(scan.scanId)).state).toBe("completed");

    const largest = await backend.getLargestFiles({ scanId: scan.scanId, limit: 5 });
    const files = largest.items.filter((n) => n.node.objectType === "file");
    expect(files.length).toBeGreaterThan(0);
    const items = files.map((n) => ({ scanId: scan.scanId, nodeId: n.node.nodeId }));

    const preview = await backend.previewOperation(plan(items));
    // A Quick-profile scan records no file identity, so `revalidate` falls
    // back to size and time for every item even on Windows: the preview must
    // say so rather than claim the platform's best case (issue #10).
    expect(preview.revalidation).toBe("sizeAndTime");
    backend.dispose();
  });

  it("excludes reparse points from the file-identity check, like Rust's ObjectType::File filter (issue #10)", () => {
    // A junction has no recorded identity in the mock (query.ts always seeds
    // one with `fileIdentity: null`), but it is not `ObjectType::File`:
    // Rust's `preview_revalidation` never looks at it, so it must not drag
    // the preview down to `sizeAndTime` either.
    const nodes = [
      {
        nodeId: 1,
        displayPath: "C:\\a\\file.bin",
        name: "file.bin",
        size: 10,
        isDirectory: false,
        objectType: "file" as const,
        relative: "file.bin",
        hasIdentity: true,
      },
      {
        nodeId: 2,
        displayPath: "C:\\a\\junction",
        name: "junction",
        size: 0,
        isDirectory: false,
        objectType: "reparsePoint" as const,
        relative: "junction",
        hasIdentity: false,
      },
    ];
    const source: MockOperationSource = {
      nodesByIds: () => nodes,
      markScansStale: () => {},
      driveKind: () => "fixed",
      groupMemberCount: () => 0,
    };
    const engine = new MockOperationEngine(source, () => NOW);
    const preview = engine.preview(
      plan(nodes.map((n) => ({ scanId: "scan-1", nodeId: n.nodeId }))),
    );
    expect(preview.revalidation).toBe("fileIdentity");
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
      error: { code: "NO_OPERATION_ITEMS", message: "Select at least one item" },
    });
    await expect(
      backend.previewOperation(plan(items, { kind: { kind: "rename", newName: "x.txt" } })),
    ).rejects.toMatchObject({
      error: { code: "RENAME_NEEDS_ONE_ITEM", message: "Rename applies to a single item" },
    });
    backend.dispose();
  });

  it("refuses a batch past the item cap, like the Rust service", async () => {
    const backend = mock();
    const { scanId } = await selection(backend, 1);
    const many = Array.from({ length: 10_001 }, (_, i) => ({ scanId, nodeId: i + 1 }));

    await expect(backend.previewOperation(plan(many))).rejects.toMatchObject({
      error: {
        code: "TOO_MANY_OPERATION_ITEMS",
        message: "At most 10000 items in one operation",
      },
    });
    backend.dispose();
  });

  it("refuses the same item listed twice", async () => {
    const backend = mock();
    const { items } = await selection(backend, 1);
    const one = items.slice(0, 1);

    await expect(backend.previewOperation(plan([...one, ...one]))).rejects.toMatchObject({
      error: {
        code: "OPERATION_ITEM_REPEATED",
        message: "The same item appears twice in one operation",
      },
    });
    backend.dispose();
  });

  it("rename takes a name that is only a name", async () => {
    const backend = mock();
    const { items } = await selection(backend, 1);

    for (const bad of ["", "  ", "..", "a/b", "a\\b", "c:name", "wat?"]) {
      await expect(
        backend.previewOperation(plan(items, { kind: { kind: "rename", newName: bad } })),
      ).rejects.toMatchObject({ error: { code: "INVALID_NAME" } });
    }

    await expect(
      backend.previewOperation(plan(items, { kind: { kind: "rename", newName: "" } })),
    ).rejects.toMatchObject({ error: { code: "INVALID_NAME", message: "Enter a name" } });
    await expect(
      backend.previewOperation(plan(items, { kind: { kind: "rename", newName: ".." } })),
    ).rejects.toMatchObject({ error: { code: "INVALID_NAME", message: "Enter a real name" } });
    await expect(
      backend.previewOperation(plan(items, { kind: { kind: "rename", newName: "a/b" } })),
    ).rejects.toMatchObject({
      error: { code: "INVALID_NAME", message: 'A name cannot contain \\ / : * ? " < > |' },
    });
    await expect(
      backend.previewOperation(plan(items, { kind: { kind: "rename", newName: "a\tb" } })),
    ).rejects.toMatchObject({
      error: { code: "INVALID_NAME", message: "A name cannot contain control characters" },
    });

    const preview = await backend.previewOperation(
      plan(items, { kind: { kind: "rename", newName: "renamed.txt" } }),
    );
    expect(preview.kind).toEqual({ kind: "rename", newName: "renamed.txt" });
    backend.dispose();
  });

  it("a destination must be a full path without traversal", async () => {
    const backend = mock();
    const { items } = await selection(backend, 2);

    await expect(
      backend.previewOperation(plan(items, { kind: { kind: "copy", destination: "" } })),
    ).rejects.toMatchObject({
      error: { code: "NO_DESTINATION", message: "Choose a destination" },
    });
    await expect(
      backend.previewOperation(
        plan(items, { kind: { kind: "copy", destination: "relative\\path" } }),
      ),
    ).rejects.toMatchObject({
      error: { code: "INVALID_DESTINATION", message: "The destination must be a full path" },
    });
    await expect(
      backend.previewOperation(
        plan(items, { kind: { kind: "move", destination: "C:\\ok\\..\\escape" } }),
      ),
    ).rejects.toMatchObject({
      error: { code: "INVALID_DESTINATION", message: "The destination must not contain .." },
    });
    await expect(
      backend.previewOperation(
        plan(items, { kind: { kind: "archiveZip", destination: "C:\\ok\0x.zip" } }),
      ),
    ).rejects.toMatchObject({
      error: {
        code: "INVALID_DESTINATION",
        message: "The destination path is not a valid path",
      },
    });
    await expect(
      backend.previewOperation(
        plan(items, { kind: { kind: "quarantine", quarantineRoot: "relative" } }),
      ),
    ).rejects.toMatchObject({ error: { code: "INVALID_DESTINATION" } });

    const quarantineRoot = "\\\\server\\share\\.omnispace-quarantine";
    const quarantinePreview = await backend.previewOperation(
      plan(items, { kind: { kind: "quarantine", quarantineRoot } }),
    );
    expect(quarantinePreview.destination).toBe(quarantineRoot);

    const forwardPreview = await backend.previewOperation(
      plan(items, { kind: { kind: "copy", destination: "D:/forward" } }),
    );
    expect(forwardPreview.destination).toBe("D:/forward");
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
