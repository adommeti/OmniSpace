import { describe, expect, it } from "vitest";

import { AppErrorException, MAX_PAGE_SIZE, type DuplicateRunConfig } from "@/lib/tauri";

import { createMockBackend } from "../mock";
import { memoryStorage } from "../mock/storage";

const NOW = new Date("2026-08-15T14:00:00Z");

function backend() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
  });
}

async function finishedScanId(b: ReturnType<typeof backend>): Promise<string> {
  const scans = await b.listScans();
  const done = scans.find((s) => s.state === "completed" || s.state === "completedWithErrors");
  expect(done, "the seed data has at least one finished scan").toBeDefined();
  return done!.scanId;
}

function config(scanId: string, overrides: Partial<DuplicateRunConfig> = {}): DuplicateRunConfig {
  return {
    scopes: [{ scanId, nodeId: null }],
    minSizeBytes: 1,
    fingerprint: true,
    verifyBytes: false,
    performancePreset: "balanced",
    ...overrides,
  };
}

/** Drive the simulated engine to a terminal state. */
async function runToEnd(b: ReturnType<typeof backend>, runId: string) {
  for (let i = 0; i < 500; i += 1) {
    const run = await b.getDuplicateRun(runId);
    if (run.state !== "running") return run;
    b.tick();
  }
  throw new Error("mock duplicate run never finished");
}

describe("mock duplicate engine", () => {
  it("stays idle until a run is explicitly started", async () => {
    const b = backend();
    expect(await b.listDuplicateRuns()).toEqual([]);
    b.tick(10);
    expect(await b.listDuplicateRuns()).toEqual([]);
  });

  it("reports groups whose redundant bytes are size times members minus one", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const started = await b.startDuplicateRun({ config: config(scanId) });
    expect(started.state).toBe("running");
    expect(started.candidateFiles).toBeGreaterThan(0);

    const run = await runToEnd(b, started.runId);
    expect(["completed", "completedWithErrors"]).toContain(run.state);
    expect(run.completedAt).not.toBeNull();
    expect(run.phase ?? null).toBeNull();

    const groups = await b.getDuplicateGroups({
      runId: run.runId,
      page: { offset: 0, limit: 50 },
    });
    expect(groups.items.length).toBeGreaterThan(0);
    for (const group of groups.items) {
      expect(group.memberCount).toBeGreaterThan(1);
      expect(group.totalBytes).toBe(group.size * group.memberCount);
      expect(group.redundantBytes).toBe(group.size * (group.memberCount - 1));
      const members = await b.getDuplicateGroupFiles({
        runId: run.runId,
        groupId: group.groupId,
        page: { offset: 0, limit: 100 },
      });
      expect(members.items).toHaveLength(Math.min(group.memberCount, 100));
      // A group is one size class: that is what makes the byte math meaningful.
      expect(new Set(members.items.map((m) => m.size))).toEqual(new Set([group.size]));
    }
    // Groups are ordered by what could be recovered, and the page is a page:
    // the run's totals cover every group, not just the ones on screen.
    const recoverable = groups.items.map((g) => g.redundantBytes);
    expect([...recoverable].sort((a, z) => z - a)).toEqual(recoverable);
    expect(groups.total).toBe(run.groupCount);
    expect(groups.items.length).toBeLessThanOrEqual(50);
    expect(run.redundantBytes).toBeGreaterThanOrEqual(recoverable.reduce((a, b2) => a + b2, 0));
  });

  it("keeps files that only share a size out of every group", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const started = await b.startDuplicateRun({ config: config(scanId) });
    const run = await runToEnd(b, started.runId);
    const groups = await b.getDuplicateGroups({
      runId: run.runId,
      page: { offset: 0, limit: MAX_PAGE_SIZE },
    });
    expect(run.duplicateFiles).toBeLessThan(run.candidateFiles);
    expect(groups.total).toBe(run.groupCount);
    // Every member on this page belongs to a group of at least two.
    expect(groups.items.every((g) => g.memberCount > 1)).toBe(true);
  });

  it("records skipped candidates instead of dropping them", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const started = await b.startDuplicateRun({ config: config(scanId) });
    const run = await runToEnd(b, started.runId);
    const failures = await b.getDuplicateFailures({
      runId: run.runId,
      page: { offset: 0, limit: 100 },
    });
    expect(failures.total).toBe(run.failureCount);
    if (run.failureCount > 0) {
      expect(run.state).toBe("completedWithErrors");
      expect(failures.items[0]?.kind).toBe("inaccessible");
      expect(failures.items[0]?.osCode).toBe(5);
    }
  });

  it("refuses a second concurrent run and reports it as a typed error", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    await b.startDuplicateRun({ config: config(scanId) });
    await expect(b.startDuplicateRun({ config: config(scanId) })).rejects.toThrow(
      AppErrorException,
    );
    await expect(b.startDuplicateRun({ config: config(scanId) })).rejects.toMatchObject({
      error: { code: "DUPLICATE_RUN_IN_PROGRESS" },
    });
  });

  it("cancels on request and keeps the run readable afterwards", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const started = await b.startDuplicateRun({ config: config(scanId) });
    await b.cancelDuplicateRun(started.runId);
    b.tick();
    const run = await b.getDuplicateRun(started.runId);
    expect(run.state).toBe("cancelled");
    const groups = await b.getDuplicateGroups({
      runId: run.runId,
      page: { offset: 0, limit: 10 },
    });
    expect(groups.items).toEqual([]);
  });

  it("deletes a finished run and refuses to delete a live one", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const started = await b.startDuplicateRun({ config: config(scanId) });
    await expect(b.deleteDuplicateRun(started.runId)).rejects.toMatchObject({
      error: { code: "DUPLICATE_RUN_ACTIVE" },
    });
    await runToEnd(b, started.runId);
    await b.deleteDuplicateRun(started.runId);
    expect(await b.listDuplicateRuns()).toEqual([]);
    await expect(b.getDuplicateRun(started.runId)).rejects.toMatchObject({
      error: { code: "DUPLICATE_RUN_NOT_FOUND" },
    });
  });

  it("byte verification doubles the reading and marks the groups verified", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const plain = await runToEnd(b, (await b.startDuplicateRun({ config: config(scanId) })).runId);
    await b.deleteDuplicateRun(plain.runId);
    const verified = await runToEnd(
      b,
      (await b.startDuplicateRun({ config: config(scanId, { verifyBytes: true }) })).runId,
    );
    expect(verified.bytesRead).toBe(plain.bytesRead * 2);
    const groups = await b.getDuplicateGroups({
      runId: verified.runId,
      page: { offset: 0, limit: 10 },
    });
    expect(groups.items.every((g) => g.verified)).toBe(true);
  });

  it("emits progress and state events for the run it is driving", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const seen: { kind: string; state: string }[] = [];
    const unsubscribe = b.onDuplicateEvent((e) =>
      seen.push({ kind: e.kind, state: e.summary.state }),
    );
    const started = await b.startDuplicateRun({ config: config(scanId) });
    await runToEnd(b, started.runId);
    unsubscribe();
    expect(seen[0]).toEqual({ kind: "state", state: "running" });
    expect(seen.at(-1)?.kind).toBe("state");
    expect(["completed", "completedWithErrors"]).toContain(seen.at(-1)?.state);
  });

  it("refuses a folder together with the whole scan, like the Rust engine", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    await expect(
      b.startDuplicateRun({
        config: config(scanId, {
          scopes: [
            { scanId, nodeId: null },
            { scanId, nodeId: 1 },
          ],
        }),
      }),
    ).rejects.toMatchObject({
      error: {
        code: "OVERLAPPING_DUPLICATE_SCOPES",
        message:
          "Two selected scopes overlap; a folder cannot be analysed together with the scan or folder that contains it",
      },
    });
    expect(await b.listDuplicateRuns()).toEqual([]);
  });

  it("refuses a folder together with an ancestor folder and accepts siblings", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const root = await b.listChildren({
      scanId,
      parentId: 1,
      sort: { key: "name", direction: "asc" },
      page: { offset: 0, limit: MAX_PAGE_SIZE },
    });
    const dirs = root.items.filter((e) => e.node.objectType === "directory");
    expect(dirs.length).toBeGreaterThanOrEqual(2);
    const d1 = dirs[0]!;
    const d3 = dirs[1]!;
    const d1Children = await b.listChildren({
      scanId,
      parentId: d1.node.nodeId,
      sort: { key: "name", direction: "asc" },
      page: { offset: 0, limit: MAX_PAGE_SIZE },
    });
    const d2 = d1Children.items.find((e) => e.node.objectType === "directory");
    expect(d2, "seed trees go deep enough to have a nested directory").toBeDefined();

    await expect(
      b.startDuplicateRun({
        config: config(scanId, {
          scopes: [
            { scanId, nodeId: d1.node.nodeId },
            { scanId, nodeId: d2!.node.nodeId },
          ],
        }),
      }),
    ).rejects.toMatchObject({ error: { code: "OVERLAPPING_DUPLICATE_SCOPES" } });

    await expect(
      b.startDuplicateRun({
        config: config(scanId, {
          scopes: [
            { scanId, nodeId: d2!.node.nodeId },
            { scanId, nodeId: d1.node.nodeId },
          ],
        }),
      }),
    ).rejects.toMatchObject({ error: { code: "OVERLAPPING_DUPLICATE_SCOPES" } });

    const siblings = await b.startDuplicateRun({
      config: config(scanId, {
        scopes: [
          { scanId, nodeId: d1.node.nodeId },
          { scanId, nodeId: d3.node.nodeId },
        ],
      }),
    });
    expect(siblings.state).toBe("running");
  });

  it("refuses more than 32 scopes like the Rust engine", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    await expect(
      b.startDuplicateRun({
        config: config(scanId, {
          scopes: Array.from({ length: 33 }, (_, i) => ({ scanId: `s${i}`, nodeId: null })),
        }),
      }),
    ).rejects.toMatchObject({
      error: { code: "TOO_MANY_DUPLICATE_SCOPES", message: "At most 32 scopes per run" },
    });
    expect(await b.listDuplicateRuns()).toEqual([]);
  });

  it("refuses the same scope listed twice", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    await expect(
      b.startDuplicateRun({
        config: config(scanId, {
          scopes: [
            { scanId, nodeId: null },
            { scanId, nodeId: null },
          ],
        }),
      }),
    ).rejects.toMatchObject({
      error: { code: "DUPLICATE_SCOPE_REPEATED", message: "The same scope was selected twice" },
    });
    expect(await b.listDuplicateRuns()).toEqual([]);
  });

  it("refuses a malformed scan id before touching any scan", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    await expect(
      b.startDuplicateRun({
        config: config(scanId, { scopes: [{ scanId: "../etc", nodeId: null }] }),
      }),
    ).rejects.toMatchObject({
      error: {
        code: "INVALID_SCAN_ID",
        message: "Scan id must be 1-64 ASCII alphanumeric, '-' or '_' characters",
      },
    });
    expect(await b.listDuplicateRuns()).toEqual([]);
  });

  it("passes an unknown scan through with its own code", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    await expect(
      b.startDuplicateRun({
        config: config(scanId, { scopes: [{ scanId: "nope", nodeId: null }] }),
      }),
    ).rejects.toMatchObject({
      error: { code: "SCAN_NOT_FOUND", message: "That scan does not exist." },
    });
    expect(await b.listDuplicateRuns()).toEqual([]);
  });

  it("respects the minimum size before anything is read", async () => {
    const b = backend();
    const scanId = await finishedScanId(b);
    const started = await b.startDuplicateRun({
      config: config(scanId, { minSizeBytes: 1024 * 1024 * 1024 * 1024 }),
    });
    const run = await runToEnd(b, started.runId);
    expect(run.candidateFiles).toBe(0);
    expect(run.bytesRead).toBe(0);
    expect(run.groupCount).toBe(0);
  });
});
