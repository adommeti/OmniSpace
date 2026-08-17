import { describe, expect, it } from "vitest";

import { AppErrorException } from "@/lib/tauri";

import { createMockBackend } from "../mock";
import { memoryStorage } from "../mock/storage";

const KEY = "syn_supersecret_value_0bc9";

function backend(storage = memoryStorage()) {
  return {
    backend: createMockBackend({ tickMs: null, latencyMs: 0, storage, seed: false }),
    storage,
  };
}

/** Everything the mock ever wrote, whatever the key. */
function dump(storage: ReturnType<typeof memoryStorage>): string {
  const seen: string[] = [];
  for (const key of [
    "omnispace.mock.settings.v1",
    "omnispace.mock.saved-locations.v1",
    "omnispace.mock.ai.v1",
  ]) {
    seen.push(storage.getItem(key) ?? "");
  }
  return seen.join("\n");
}

describe("mock backend: AI provider", () => {
  it("reports the same defaults as the Rust service", async () => {
    const { backend: b } = backend();
    const status = await b.getAiStatus();
    expect(status).toMatchObject({
      configured: false,
      enabled: false,
      baseUrl: "https://api.synthetic.new/openai/v1",
      model: "syn:large:text",
      insecureTransport: false,
      secretStorageAvailable: true,
    });
    expect(status.suggestedModels.map((m) => m.id)).toEqual([
      "syn:large:text",
      "syn:small:text",
      "syn:large:vision",
      "syn:small:vision",
    ]);
  });

  it("never persists the key and never returns it", async () => {
    const { backend: b, storage } = backend();
    const status = await b.setAiApiKey(KEY);
    expect(status.configured).toBe(true);
    expect(JSON.stringify(status)).not.toContain(KEY);

    // Force the mock to write everything it does persist, then check it all.
    await b.updateAppSettings(await b.getAppSettings());
    await b.updateAiSettings({ model: "syn:small:text", enabled: true });
    expect(dump(storage)).not.toContain(KEY);
    expect(JSON.stringify(await b.getAiStatus())).not.toContain(KEY);
    expect(JSON.stringify(await b.testAiConnection())).not.toContain(KEY);
    expect(JSON.stringify(await b.listAiModels())).not.toContain(KEY);
  });

  it("refuses provider calls until a key is stored", async () => {
    const { backend: b } = backend();
    await expect(b.listAiModels()).rejects.toMatchObject({ error: { code: "AI_NOT_CONFIGURED" } });
    await expect(b.testAiConnection()).rejects.toBeInstanceOf(AppErrorException);
    await b.setAiApiKey(KEY);
    await expect(b.listAiModels()).resolves.toHaveLength(4);
  });

  it("validates keys, base URLs and models with the Rust error codes", async () => {
    const { backend: b } = backend();
    await expect(b.setAiApiKey("   ")).rejects.toMatchObject({
      error: { code: "AI_INVALID_API_KEY" },
    });
    await expect(b.setAiApiKey("has spaces")).rejects.toMatchObject({
      error: { code: "AI_INVALID_API_KEY" },
    });
    await expect(b.updateAiSettings({ baseUrl: "ftp://nope" })).rejects.toMatchObject({
      error: { code: "AI_INVALID_BASE_URL" },
    });
    await expect(
      b.updateAiSettings({ baseUrl: "https://user:pass@api.synthetic.new/v1" }),
    ).rejects.toMatchObject({ error: { code: "AI_INVALID_BASE_URL" } });
    await expect(b.updateAiSettings({ model: "  " })).rejects.toMatchObject({
      error: { code: "AI_INVALID_MODEL" },
    });
  });

  it("normalises the base URL and flags plain http", async () => {
    const { backend: b } = backend();
    const status = await b.updateAiSettings({ baseUrl: "http://localhost:11434/v1/" });
    expect(status.baseUrl).toBe("http://localhost:11434/v1");
    expect(status.insecureTransport).toBe(true);
  });

  it("clearing the key is idempotent and switches the analyst off at the source", async () => {
    const { backend: b } = backend();
    await b.setAiApiKey(KEY);
    await b.updateAiSettings({ enabled: true });
    expect((await b.clearAiApiKey()).configured).toBe(false);
    expect((await b.clearAiApiKey()).configured).toBe(false);
    await expect(b.listAiModels()).rejects.toMatchObject({ error: { code: "AI_NOT_CONFIGURED" } });
  });

  it("refuses to store a key when the machine has no credential store", async () => {
    const b = createMockBackend({
      tickMs: null,
      latencyMs: 0,
      storage: memoryStorage(),
      seed: false,
      secretStorageAvailable: false,
    });
    await expect(b.setAiApiKey(KEY)).rejects.toMatchObject({
      error: { code: "SECRET_STORE_UNAVAILABLE" },
    });
    expect((await b.getAiStatus()).secretStorage).toBe("unavailable");
  });
});
