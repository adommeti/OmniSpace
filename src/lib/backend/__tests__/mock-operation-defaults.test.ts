import { describe, expect, it } from "vitest";

import { DEFAULT_APP_SETTINGS, type AppSettings } from "@/lib/tauri";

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

function withShares(shares: AppSettings["smbQuarantine"]["shares"]): AppSettings {
  return { ...DEFAULT_APP_SETTINGS, smbQuarantine: { shares } };
}

describe("mock backend: operation defaults", () => {
  it("ships the documented defaults", async () => {
    const settings = await backend().getAppSettings();
    expect(settings.operations).toEqual({
      collisionPolicy: "skip",
      archiveFolder: null,
      copyMoveDestination: null,
    });
    expect(settings.smbQuarantine).toEqual({ shares: [] });
  });

  it("never stores overwrite as the default and drops relative folders", async () => {
    const saved = await backend().updateAppSettings({
      ...DEFAULT_APP_SETTINGS,
      operations: {
        collisionPolicy: "overwrite",
        archiveFolder: "archives",
        copyMoveDestination: "\\\\fs01\\eng\\staging",
      },
    });
    expect(saved.operations).toEqual({
      collisionPolicy: "skip",
      archiveFolder: null,
      copyMoveDestination: "\\\\fs01\\eng\\staging",
    });
  });

  it("rejects a UNC path without a share, like the Rust is_full_path", async () => {
    const saved = await backend().updateAppSettings({
      ...DEFAULT_APP_SETTINGS,
      operations: {
        collisionPolicy: "skip",
        archiveFolder: "\\\\fs01",
        copyMoveDestination: "\\\\",
      },
    });
    expect(saved.operations).toEqual({
      collisionPolicy: "skip",
      archiveFolder: null,
      copyMoveDestination: null,
    });

    const kept = await backend().updateAppSettings({
      ...DEFAULT_APP_SETTINGS,
      operations: {
        collisionPolicy: "skip",
        archiveFolder: "\\\\fs01\\eng",
        copyMoveDestination: "D:\\Archives",
      },
    });
    expect(kept.operations).toEqual({
      collisionPolicy: "skip",
      archiveFolder: "\\\\fs01\\eng",
      copyMoveDestination: "D:\\Archives",
    });
  });

  it("normalises, drops and deduplicates share entries like the Rust service", async () => {
    const saved = await backend().updateAppSettings(
      withShares([
        { share: "\\\\FS01\\Eng", root: "\\\\fs01\\eng\\q-first" },
        { share: "\\\\fs02\\home$", root: "\\\\fs01\\eng\\.omnispace-quarantine" },
        { share: "\\\\fs03\\finance", root: "quarantine" },
        { share: "D:\\", root: "D:\\q" },
        { share: "\\\\fs01\\eng\\", root: "\\\\FS01\\ENG\\q-last" },
        { share: "\\\\fs03\\finance", root: "\\\\fs03\\finance\\.omnispace-quarantine" },
      ]),
    );
    expect(saved.smbQuarantine.shares).toEqual([
      { share: "\\\\fs01\\eng", root: "\\\\FS01\\ENG\\q-last" },
      { share: "\\\\fs03\\finance", root: "\\\\fs03\\finance\\.omnispace-quarantine" },
    ]);
  });

  it("recognises the \\\\?\\UNC\\server\\share long-path form like the Rust share_of", async () => {
    const saved = await backend().updateAppSettings(
      withShares([
        {
          share: "\\\\?\\UNC\\fs04\\data",
          root: "\\\\?\\UNC\\fs04\\data\\.omnispace-quarantine",
        },
      ]),
    );
    expect(saved.smbQuarantine.shares).toEqual([
      {
        share: "\\\\fs04\\data",
        root: "\\\\?\\UNC\\fs04\\data\\.omnispace-quarantine",
      },
    ]);
  });

  it("survives a stored row written before the operation fields existed", async () => {
    const storage = memoryStorage();
    const { operations: _o, smbQuarantine: _q, ...legacy } = DEFAULT_APP_SETTINGS;
    storage.setItem("omnispace.mock.settings.v1", JSON.stringify(legacy));
    const settings = await backend({ storage }).getAppSettings();
    expect(settings.operations).toEqual(DEFAULT_APP_SETTINGS.operations);
    expect(settings.smbQuarantine).toEqual(DEFAULT_APP_SETTINGS.smbQuarantine);
  });
});

describe("mock backend: quarantine roots", () => {
  // The upper-cased-drive and no-drive branches of the resolver's suggested
  // root are not exercised: every displayPath passes through parseWindowsPath,
  // which already upper-cases the drive, so the mock cannot produce such input.

  async function items(b: ReturnType<typeof backend>, scanId: string, count: number) {
    const largest = await b.getLargestFiles({ scanId, limit: 20 });
    return largest.items
      .filter((n) => n.node.objectType === "file")
      .slice(0, count)
      .map((n) => ({ scanId, nodeId: n.node.nodeId }));
  }

  it("suggests a root per share and per local drive, and maps configured shares", async () => {
    const b = backend();
    // scan-completed-01 is C:\ ; scan-errors-01 is \\fs02.corp.example\home$
    const local = await items(b, "scan-completed-01", 2);
    const share = await items(b, "scan-errors-01", 2);

    const suggested = await b.resolveQuarantineRoots([...local, ...share]);
    expect(suggested).toEqual([
      { share: null, root: "C:\\.omnispace-quarantine", suggested: true, items: local },
      {
        share: "\\\\fs02.corp.example\\home$",
        root: "\\\\fs02.corp.example\\home$\\.omnispace-quarantine",
        suggested: true,
        items: share,
      },
    ]);

    await b.updateAppSettings(
      withShares([
        { share: "\\\\FS02.corp.example\\home$", root: "\\\\fs02.corp.example\\home$\\q" },
      ]),
    );
    const mapped = await b.resolveQuarantineRoots(share);
    expect(mapped).toEqual([
      {
        share: "\\\\fs02.corp.example\\home$",
        root: "\\\\fs02.corp.example\\home$\\q",
        suggested: false,
        items: share,
      },
    ]);
  });

  it("refuses an unknown node rather than dropping it", async () => {
    const b = backend();
    await expect(
      b.resolveQuarantineRoots([{ scanId: "scan-completed-01", nodeId: 9_999_999 }]),
    ).rejects.toMatchObject({ error: { code: "NODE_NOT_FOUND" } });
  });
});

describe("mock backend: destination picker", () => {
  it("is a dismissed dialog unless the test scripts a pick", async () => {
    expect(await backend().pickDestination("folder", null)).toBeNull();
    const scripted = backend({
      pickDestination: (kind) => (kind === "folder" ? "D:\\picked" : null),
    });
    expect(await scripted.pickDestination("folder", "D:\\start")).toBe("D:\\picked");
    expect(await scripted.pickDestination("archive", null)).toBeNull();
  });
});
