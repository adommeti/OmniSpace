import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { getAppInfo } from "../commands/app";
import { AppErrorException } from "../errors";

/** `mockIPC` does not flip `isTauri()`; the runtime sets `globalThis.isTauri` itself. */
function setTauriRuntime(present: boolean) {
  (globalThis as { isTauri?: boolean }).isTauri = present ? true : undefined;
}

describe("getAppInfo", () => {
  beforeEach(() => {
    mockWindows("main");
    setTauriRuntime(true);
  });

  afterEach(() => {
    clearMocks();
    setTauriRuntime(false);
  });

  it("fails with RUNTIME_UNAVAILABLE outside Tauri", async () => {
    setTauriRuntime(false);
    await expect(getAppInfo()).rejects.toMatchObject({
      error: { code: "RUNTIME_UNAVAILABLE", category: "internal" },
    });
  });

  it("returns the typed DTO from the backend", async () => {
    mockIPC((cmd) => {
      if (cmd === "get_app_info") {
        return {
          name: "OmniSpace AI",
          version: "0.1.0",
          platform: "macos",
          debugBuild: true,
          scannerAvailable: false,
        };
      }
      throw new Error(`unexpected command ${cmd}`);
    });
    const info = await getAppInfo();
    expect(info.name).toBe("OmniSpace AI");
    expect(info.scannerAvailable).toBe(false);
  });

  it("normalises backend AppError payloads", async () => {
    mockIPC(() => {
      throw {
        code: "NOT_IMPLEMENTED",
        category: "internal",
        message: "not yet",
        retryable: false,
      };
    });
    const err = await getAppInfo().catch((e: unknown) => e);
    expect(err).toBeInstanceOf(AppErrorException);
    expect((err as AppErrorException).error.code).toBe("NOT_IMPLEMENTED");
  });
});
