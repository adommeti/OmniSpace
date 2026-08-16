import { describe, expect, it } from "vitest";

import { AppErrorException, type ScanOptions, type StartScansRequest } from "@/lib/tauri";

import { createMockBackend } from "../mock";
import { memoryStorage } from "../mock/storage";

const NOW = new Date("2026-08-15T14:00:00Z");

const options: ScanOptions = {
  profile: "standard",
  collectOwner: false,
  collectAllocatedSize: true,
  collectReparseMetadata: true,
  collectFileIdentity: true,
  reparsePolicy: "never",
  performancePreset: "balanced",
  exclusions: [],
};

/** A backend with no seed data and a chosen concurrency limit. */
async function withConcurrency(concurrency: number) {
  const b = createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
    seed: false,
  });
  const settings = await b.getAppSettings();
  await b.updateAppSettings({
    ...settings,
    performance: { ...settings.performance, globalScanConcurrency: concurrency },
  });
  return b;
}

function request(paths: string[]): StartScansRequest {
  return {
    targets: paths.map((displayPath) => ({
      displayPath,
      targetKind: displayPath.startsWith("\\\\") ? "uncPath" : "localVolume",
      saveLocation: false,
    })),
    options,
  };
}

describe("mock scan governance", () => {
  it("queues scans beyond the concurrency limit and promotes them in turn", async () => {
    const b = await withConcurrency(1);
    const started = await b.startScans(request(["C:\\", "D:\\"]));
    expect(started.started).toHaveLength(2);
    const first = started.started[0]!.scanId;
    const second = started.started[1]!.scanId;

    const states = async () => (await b.listScans()).map((s) => `${s.scanId}:${s.state}`);
    expect(await states()).toEqual([`${first}:running`, `${second}:queued`]);

    const diagnostics = await b.getScanDiagnostics();
    expect(diagnostics.runningScans).toBe(1);
    expect(diagnostics.queuedScans).toBe(1);
    expect(diagnostics.resources.admission.capacity).toBe(1);
    expect(diagnostics.resources.metadataWorkers.inUse).toBeLessThanOrEqual(
      diagnostics.resources.metadataWorkers.capacity,
    );

    // Cancelling is not instant: the scan flushes committed batches first, so
    // the slot frees only once it reaches `cancelled`.
    await b.cancelScan(first);
    expect((await b.getScan(first)).state).toBe("cancelling");
    b.tick(3);
    expect((await b.getScan(first)).state).toBe("cancelled");
    expect((await b.getScan(second)).state).toBe("running");
  });

  it("pauses a scan, frees its workers for the queued one, and resumes it", async () => {
    const b = await withConcurrency(1);
    const started = await b.startScans(request(["C:\\", "D:\\"]));
    const first = started.started[0]!.scanId;
    const second = started.started[1]!.scanId;
    b.tick(2);

    const paused = await b.pauseScan(first);
    expect(paused.state).toBe("paused");

    const sessions = (await b.getScanDiagnostics()).sessions;
    const pausedSession = sessions.find((s) => s.scanId === first);
    expect(pausedSession?.workers).toBe(0);
    expect(pausedSession?.progress.recordsCommitted).toBeGreaterThan(0);
    // The freed slot went to the queued scan.
    expect((await b.getScan(second)).state).toBe("running");

    const resumed = await b.resumeScan(first);
    // One slot, still taken by the promoted scan: the resumed scan re-queues.
    expect(resumed.state).toBe("queued");
    await b.cancelScan(second);
    b.tick(3);
    expect((await b.getScan(first)).state).toBe("running");
  });

  it("refuses to pause a scan that is no longer enumerating", async () => {
    const b = await withConcurrency(2);
    const started = await b.startScans(request(["C:\\"]));
    const scanId = started.started[0]!.scanId;
    // Run it to completion, then try to pause.
    b.tick(120);
    expect((await b.getScan(scanId)).state).not.toBe("running");
    await expect(b.pauseScan(scanId)).rejects.toBeInstanceOf(AppErrorException);
    await expect(b.pauseScan(scanId)).rejects.toMatchObject({
      error: { code: "SCAN_NOT_PAUSABLE" },
    });
  });

  it("keeps partial results when a target disconnects mid-scan", async () => {
    const b = await withConcurrency(2);
    const started = await b.startScans(request(["\\\\fs01.corp.example\\engineering"]));
    const scanId = started.started[0]!.scanId;
    b.tick(3);
    const before = await b.getScan(scanId);
    expect(before.fileCount).toBeGreaterThan(0);

    b.simulateDisconnect(scanId);
    const after = await b.getScan(scanId);
    expect(after.state).toBe("completedWithErrors");
    expect(after.failure).toMatchObject({
      code: "TARGET_DISCONNECTED",
      category: "network",
      retryable: true,
      osCode: 64,
    });
    expect(after.fileCount).toBe(before.fileCount);
    expect(after.errorCount).toBeGreaterThan(before.errorCount);
  });

  it("caps SMB scans with the network preset", async () => {
    const b = await withConcurrency(3);
    await b.startScans(request(["\\\\fs01.corp.example\\engineering", "C:\\"]));
    const { sessions, resources } = await b.getScanDiagnostics();
    const network = sessions.find((s) => s.network);
    expect(network).toBeDefined();
    expect(network!.workers).toBeLessThanOrEqual(resources.maxWorkersPerNetworkScan);
    expect(resources.networkWorkers.inUse).toBeLessThanOrEqual(resources.networkWorkers.capacity);
    for (const session of sessions) {
      if (session.state === "running") expect(session.workers).toBeGreaterThanOrEqual(1);
    }
  });
});
