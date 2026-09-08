import { describe, expect, it } from "vitest";

import {
  AppErrorException,
  DEFAULT_APP_SETTINGS,
  type ScanEvent,
  type ScanOptions,
} from "@/lib/tauri";

import { createMockBackend } from "../mock";
import { memoryStorage } from "../mock/storage";

const NOW = new Date("2026-08-15T14:00:00Z");

function backend(overrides: Parameters<typeof createMockBackend>[0] = {}) {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
    ...overrides,
  });
}

/** Resolves a rejected promise to its `AppError`, or `null` if it did not reject. */
function failure(p: Promise<unknown>): Promise<unknown> {
  return p.then(
    () => null,
    (e: unknown) => (e instanceof AppErrorException ? e.error : null),
  );
}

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

describe("mock backend: locations", () => {
  it("lists volumes by kind and validates drive letters against them", async () => {
    const b = backend();
    const volumes = await b.listVolumes();
    expect(volumes.map((v) => v.kind)).toEqual(
      expect.arrayContaining(["fixed", "removable", "mapped"]),
    );
    await expect(b.validateLocation({ path: "c:" })).resolves.toMatchObject({
      displayPath: "C:\\",
      targetKind: "localVolume",
      access: "available",
      filesystem: "NTFS",
    });
    await expect(b.validateLocation({ path: "Z:\\" })).resolves.toMatchObject({
      targetKind: "mappedDrive",
      access: "available",
    });
    await expect(b.validateLocation({ path: "Y:\\" })).resolves.toMatchObject({
      access: "unavailable",
      error: { code: "MAPPED_DRIVE_DISCONNECTED", osCode: 53 },
    });
    await expect(b.validateLocation({ path: "Q:\\" })).resolves.toMatchObject({
      access: "unavailable",
      error: { code: "DRIVE_NOT_FOUND" },
    });
  });

  it("probes UNC paths without credentials and rejects bad syntax with typed errors", async () => {
    const b = backend();
    await expect(b.validateLocation({ path: "\\\\server\\share" })).resolves.toMatchObject({
      displayPath: "\\\\server\\share",
      targetKind: "uncPath",
      access: "available",
    });
    await expect(
      b.validateLocation({ path: "\\\\fs02.corp.example\\home$" }),
    ).resolves.toMatchObject({ access: "denied", error: { category: "permission", osCode: 5 } });
    await expect(b.validateLocation({ path: "\\\\nas-old\\archive" })).resolves.toMatchObject({
      access: "unavailable",
      error: { category: "network" },
    });
    await expect(b.validateLocation({ path: "\\\\server" })).rejects.toBeInstanceOf(
      AppErrorException,
    );
    await b.validateLocation({ path: "\\\\server" }).catch((e: AppErrorException) => {
      expect(e.error).toMatchObject({ code: "PATH_UNC_INCOMPLETE", category: "validation" });
    });
  });

  it("persists saved locations and settings in the provided non-secret storage", async () => {
    const storage = memoryStorage();
    const a = backend({ storage });
    const saved = await a.saveLocation({
      displayPath: "\\\\server\\share",
      targetKind: "uncPath",
      displayName: "Team share",
      pinned: true,
    });
    await a.updateAppSettings({
      ...DEFAULT_APP_SETTINGS,
      scanDefaults: { ...DEFAULT_APP_SETTINGS.scanDefaults, profile: "admin" },
      performance: { ...DEFAULT_APP_SETTINGS.performance, metadataWorkers: 999 },
    });

    // A fresh backend over the same storage sees both.
    const b = backend({ storage });
    const locations = await b.listSavedLocations();
    expect(locations.find((l) => l.locationId === saved.locationId)).toMatchObject({
      displayName: "Team share",
      pinned: true,
    });
    const settings = await b.getAppSettings();
    expect(settings.scanDefaults.profile).toBe("admin");
    // Out-of-range values are clamped, never trusted.
    expect(settings.performance.metadataWorkers).toBe(32);
    expect(JSON.stringify(storage.getItem("omnispace.mock.settings.v1"))).not.toContain("apiKey");

    await b.removeSavedLocation(saved.locationId);
    expect((await b.listSavedLocations()).some((l) => l.locationId === saved.locationId)).toBe(
      false,
    );
  });

  it("saveLocation applies the Rust path, kind and exclusion rules and stores the normalised path", async () => {
    const b = backend();
    const before = (await b.listSavedLocations()).length;
    await expect(
      failure(b.saveLocation({ displayPath: "", targetKind: "localVolume", displayName: "x" })),
    ).resolves.toMatchObject({ code: "PATH_EMPTY", category: "validation", path: "" });
    await expect(
      failure(
        b.saveLocation({
          displayPath: "C:\\bad<name",
          targetKind: "localFolder",
          displayName: "x",
        }),
      ),
    ).resolves.toMatchObject({ code: "PATH_INVALID_CHARS", path: "C:\\bad<name" });
    await expect(
      failure(
        b.saveLocation({
          displayPath: "\\\\srv\\share",
          targetKind: "localVolume",
          displayName: "x",
        }),
      ),
    ).resolves.toMatchObject({
      code: "LOCATION_KIND_MISMATCH",
      category: "validation",
      path: "\\\\srv\\share",
      message:
        "'\\\\srv\\share' does not match the requested location kind (LocalVolume); it looks like UncPath.",
    });
    await expect(
      failure(b.saveLocation({ displayPath: "E:\\Data", targetKind: "uncPath", displayName: "x" })),
    ).resolves.toMatchObject({ code: "LOCATION_KIND_MISMATCH" });
    await expect(
      failure(
        b.saveLocation({
          displayPath: "E:\\Data",
          targetKind: "localFolder",
          displayName: "x",
          defaultExclusions: ["   "],
        }),
      ),
    ).resolves.toMatchObject({ code: "INVALID_EXCLUSION", message: "Exclusion cannot be empty." });
    await expect(
      failure(
        b.saveLocation({
          displayPath: "E:\\Data",
          targetKind: "localFolder",
          displayName: "x",
          defaultExclusions: ["a|b"],
        }),
      ),
    ).resolves.toMatchObject({
      code: "INVALID_EXCLUSION",
      message: 'Exclusion contains characters Windows does not allow: < > " |',
    });
    expect((await b.listSavedLocations()).length).toBe(before); // no partial write

    // mappedDrive is the one allowed divergence for any drive path (saved.rs check_target_kind).
    await expect(
      b.saveLocation({ displayPath: "E:\\Data", targetKind: "mappedDrive", displayName: "x" }),
    ).resolves.toMatchObject({ targetKind: "mappedDrive", displayPath: "E:\\Data" });
    // Normalisation: bare `e:` -> `E:\`, blank name falls back to the normalised path, patterns trimmed.
    await expect(
      b.saveLocation({
        displayPath: "e:",
        targetKind: "localVolume",
        displayName: "   ",
        defaultExclusions: [" *.tmp "],
      }),
    ).resolves.toMatchObject({
      displayPath: "E:\\",
      displayName: "E:\\",
      defaultExclusions: ["*.tmp"],
    });
  });

  it("updateSavedLocation re-validates exclusions, trims the name and ignores undefined patch keys", async () => {
    const b = backend();
    const saved = await b.saveLocation({
      displayPath: "E:\\Data",
      targetKind: "localFolder",
      displayName: "Data",
      pinned: true,
      defaultExclusions: ["*.tmp"],
    });
    await expect(
      failure(b.updateSavedLocation(saved.locationId, { defaultExclusions: ["a|b"] })),
    ).resolves.toMatchObject({ code: "INVALID_EXCLUSION" });
    await expect(
      b.updateSavedLocation(saved.locationId, { displayName: "  Renamed  " }),
    ).resolves.toMatchObject({
      displayName: "Renamed",
      pinned: true,
      defaultExclusions: ["*.tmp"],
    });
    await expect(
      b.updateSavedLocation(saved.locationId, { displayName: "   ", pinned: undefined }),
    ).resolves.toMatchObject({ displayName: "E:\\Data", pinned: true });
    await expect(
      b.updateSavedLocation(saved.locationId, { defaultExclusions: [" *.log "] }),
    ).resolves.toMatchObject({ defaultExclusions: ["*.log"] });
    await expect(
      failure(b.updateSavedLocation("missing", { pinned: true })),
    ).resolves.toMatchObject({
      code: "LOCATION_NOT_FOUND",
      message: "That saved location no longer exists.",
    });
  });
});

describe("mock backend: scans", () => {
  it("starts independent scans, progresses them per tick and cancels one without touching others", async () => {
    const b = backend({ seed: false });
    const events: ScanEvent[] = [];
    b.onScanEvent((e) => events.push(e));

    const response = await b.startScans({
      targets: [
        { displayPath: "C:\\", targetKind: "localVolume", saveLocation: true },
        { displayPath: "Z:\\", targetKind: "mappedDrive", saveLocation: false },
        { displayPath: "\\\\server\\share", targetKind: "uncPath", saveLocation: true },
      ],
      options,
    });
    expect(response.rejected).toEqual([]);
    expect(response.started).toHaveLength(3);
    const [c, z, unc] = response.started;
    if (!c || !z || !unc) throw new Error("expected three scans");

    let scans = await b.listScans();
    expect(scans.map((s) => s.state)).toEqual(["running", "running", "running"]);
    // Friendly names derive from volume labels / UNC parts.
    expect(scans.find((s) => s.scanId === c.scanId)?.displayName).toBe("C: System");
    expect(scans.find((s) => s.scanId === unc.scanId)?.displayName).toBe("server share");

    b.tick(3);
    scans = await b.listScans();
    const cScan = scans.find((s) => s.scanId === c.scanId);
    const zScan = scans.find((s) => s.scanId === z.scanId);
    expect(cScan?.fileCount).toBeGreaterThan(0);
    expect(cScan?.progress?.phase).toBe("enumerating");
    expect(cScan?.allocatedBytes).not.toBeNull();
    // Mapped drives report no allocated size in the simulation (SMB semantics).
    expect(zScan?.allocatedBytes).toBeNull();
    expect(cScan?.fileCount).not.toBe(zScan?.fileCount);

    await b.cancelScan(z.scanId);
    expect((await b.getScan(z.scanId)).state).toBe("cancelling");
    b.tick(2);
    scans = await b.listScans();
    expect(scans.find((s) => s.scanId === z.scanId)?.state).toBe("cancelled");
    expect(scans.find((s) => s.scanId === c.scanId)?.state).toBe("running");
    expect(scans.find((s) => s.scanId === unc.scanId)?.state).toBe("running");

    // Run everything to completion; the UNC scan records errors along the way.
    b.tick(80);
    scans = await b.listScans();
    expect(scans.find((s) => s.scanId === c.scanId)?.state).toBe("completed");
    expect(scans.find((s) => s.scanId === unc.scanId)?.state).toBe("completedWithErrors");
    expect(scans.find((s) => s.scanId === unc.scanId)?.progress).toBeUndefined();

    // Saved locations were upserted for the flagged targets and refreshed on completion.
    const saved = await b.listSavedLocations();
    expect(saved.map((l) => l.displayPath).sort()).toEqual(["C:\\", "\\\\server\\share"]);
    expect(saved.find((l) => l.displayPath === "C:\\")?.lastScannedAt).toBe(NOW.toISOString());

    expect(events.some((e) => e.kind === "progress")).toBe(true);
    expect(events.filter((e) => e.kind === "state" && e.scan.state === "cancelled")).toHaveLength(
      1,
    );
    await expect(b.cancelScan(z.scanId)).rejects.toBeInstanceOf(AppErrorException);
  });

  it("rejects unreachable, duplicate and already-running targets per item", async () => {
    const b = backend({ seed: false });
    const first = await b.startScans({
      targets: [{ displayPath: "D:\\", targetKind: "localVolume", saveLocation: false }],
      options,
    });
    expect(first.started).toHaveLength(1);
    const second = await b.startScans({
      targets: [
        { displayPath: "d:", targetKind: "localVolume", saveLocation: false },
        { displayPath: "\\\\nas-old\\archive", targetKind: "uncPath", saveLocation: false },
        { displayPath: "E:\\", targetKind: "localVolume", saveLocation: false },
        { displayPath: "e:\\", targetKind: "localVolume", saveLocation: false },
        { displayPath: "not a path", targetKind: "localFolder", saveLocation: false },
      ],
      options,
    });
    expect(second.started.map((s) => s.displayPath)).toEqual(["E:\\"]);
    expect(second.rejected.map((r) => r.error.code)).toEqual([
      "SCAN_ALREADY_RUNNING",
      "TARGET_UNREACHABLE",
      "DUPLICATE_TARGET",
      "PATH_RELATIVE",
    ]);
  });

  it("fails a denied share during the scan and queues beyond the concurrency limit", async () => {
    const b = backend({ seed: false });
    await b.updateAppSettings({
      ...DEFAULT_APP_SETTINGS,
      performance: { ...DEFAULT_APP_SETTINGS.performance, globalScanConcurrency: 1 },
    });
    const res = await b.startScans({
      targets: [
        { displayPath: "\\\\fs02.corp.example\\home$", targetKind: "uncPath", saveLocation: false },
        { displayPath: "C:\\", targetKind: "localVolume", saveLocation: false },
      ],
      options,
    });
    const [denied, c] = res.started;
    if (!denied || !c) throw new Error("expected two scans");
    expect((await b.getScan(c.scanId)).state).toBe("queued");
    b.tick(2);
    const failed = await b.getScan(denied.scanId);
    expect(failed.state).toBe("failed");
    expect(failed.failure).toMatchObject({ category: "permission" });
    // The queued scan takes the freed slot.
    expect((await b.getScan(c.scanId)).state).toBe("running");
  });

  it("seeds the demo scans and keeps them ticking towards completion", async () => {
    const b = backend();
    const initial = await b.listScans();
    expect(initial).toHaveLength(8);
    b.tick(60);
    const later = await b.listScans();
    expect(later.find((s) => s.scanId === "scan-cancelling-01")?.state).toBe("cancelled");
    expect(later.find((s) => s.scanId === "scan-running-01")?.state).toBe("completedWithErrors");
  });
});

describe("mock backend: import drop", () => {
  it("fans simulated drops out to onFileDrop listeners until unsubscribed", () => {
    const b = backend();
    const seen: unknown[] = [];
    const unsubscribe = b.onFileDrop((event) => seen.push(event));

    b.simulateFileDrop(["C:\\a.omniscan"]);
    unsubscribe();
    b.simulateFileDrop(["C:\\b.omniscan"]);

    expect(seen).toEqual([{ type: "drop", paths: ["C:\\a.omniscan"] }]);
  });

  it("rejects a non-.omniscan path with IMPORT_SOURCE_WRONG_EXTENSION", async () => {
    const b = backend();
    const err = await b.importScan("C:\\x\\a.zip").catch((e: unknown) => e);
    expect(err).toBeInstanceOf(AppErrorException);
    expect((err as AppErrorException).error).toMatchObject({
      code: "IMPORT_SOURCE_WRONG_EXTENSION",
      category: "import",
      message: "OmniSpace only imports .omniscan files",
    });
  });

  it("rejects a missing package with IMPORT_SOURCE_NOT_FOUND", async () => {
    const b = backend();
    const err = await b.importScan("C:\\x\\missing.omniscan").catch((e: unknown) => e);
    expect(err).toBeInstanceOf(AppErrorException);
    expect((err as AppErrorException).error).toMatchObject({
      code: "IMPORT_SOURCE_NOT_FOUND",
      category: "import",
      message: "That file could not be found",
    });
  });
});
