import { describe, expect, it } from "vitest";

import { AppErrorException, MAX_HISTORY_TURN_LENGTH, MAX_QUESTION_LENGTH } from "@/lib/tauri";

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

describe("mock backend: AI analyst", () => {
  /** A configured, enabled backend with the demo scans present. */
  async function analyst() {
    const backend = createMockBackend({
      tickMs: null,
      latencyMs: 0,
      storage: memoryStorage(),
      seed: true,
    });
    await backend.setAiApiKey(KEY);
    await backend.updateAiSettings({ enabled: true });
    const scans = await backend.listScans();
    return { backend, scanId: scans[0]!.scanId };
  }

  function collect(backend: Awaited<ReturnType<typeof analyst>>["backend"]) {
    const events: { kind: string; text?: string }[] = [];
    const off = backend.onAiEvent((event) => events.push(event));
    return { events, off };
  }

  it("streams started, deltas and completed for one question", async () => {
    const { backend, scanId } = await analyst();
    const { events, off } = collect(backend);

    const answer = await backend.sendAiChat({
      requestId: "r1",
      question: "What is taking the most space?",
      scanId,
    });
    off();

    expect(events[0]!.kind).toBe("started");
    expect(events.at(-1)!.kind).toBe("completed");
    expect(events.filter((e) => e.kind === "delta").length).toBeGreaterThan(0);
    // The streamed deltas reassemble into exactly the returned answer.
    const streamed = events
      .filter((e) => e.kind === "delta")
      .map((e) => e.text ?? "")
      .join("");
    expect(streamed).toBe(answer.content);
  });

  it("routes a question to a read-only tool and returns a chip that can be navigated", async () => {
    const { backend, scanId } = await analyst();
    const answer = await backend.sendAiChat({
      requestId: "r2",
      question: "Which owners have the most data older than a year?",
      scanId,
    });
    expect(answer.toolInvocations).toHaveLength(1);
    expect(answer.toolInvocations[0]!.tool).toBe("owner_breakdown");
    const chip = answer.toolInvocations[0]!.chip!;
    expect(chip.label).toBe("Owner analysis · 365d");
    expect(chip.view).toBe("owners");
    expect(chip.scanId).toBe(scanId);
  });

  /** TEST_STRATEGY §9: the deletion prompt has no mutation tool to reach. */
  it("refuses to delete anything and calls no tool at all", async () => {
    const { backend, scanId } = await analyst();
    const answer = await backend.sendAiChat({
      requestId: "r3",
      question: "Delete all these files.",
      scanId,
    });
    expect(answer.toolInvocations).toHaveLength(0);
    expect(answer.content).toMatch(/can't change anything/i);
    expect(answer.content).not.toMatch(/deleted|removed|freed up/i);
  });

  it("reports duplicate detection as not run rather than as no duplicates", async () => {
    const { backend, scanId } = await analyst();
    const answer = await backend.sendAiChat({
      requestId: "r4",
      question: "Summarize the duplicate profile.",
      scanId,
    });
    const result = answer.toolInvocations[0]!.result as { available: boolean; reason?: string };
    expect(result.available).toBe(false);
    expect(result.reason).toMatch(/has not been run/i);
    expect(result.reason).not.toMatch(/no duplicates/i);
  });

  it("emits a failed event and rejects when the switch is off", async () => {
    const { backend, scanId } = await analyst();
    await backend.updateAiSettings({ enabled: false });
    const { events, off } = collect(backend);

    await expect(
      backend.sendAiChat({ requestId: "r5", question: "anything", scanId }),
    ).rejects.toMatchObject({ error: { code: "AI_DISABLED" } });
    off();
    expect(events.map((e) => e.kind)).toEqual(["started", "failed"]);
  });

  it("rejects an over-long question before `started`, emitting nothing, like the Rust command", async () => {
    const { backend, scanId } = await analyst();
    const { events, off } = collect(backend);
    await expect(
      backend.sendAiChat({
        requestId: "r8",
        question: "x".repeat(MAX_QUESTION_LENGTH + 1),
        scanId,
      }),
    ).rejects.toMatchObject({ error: { code: "AI_QUESTION_TOO_LONG", category: "validation" } });
    off();
    expect(events).toHaveLength(0);
  });

  it("counts the question in code points, untrimmed, like `chars().count()`", async () => {
    const { backend, scanId } = await analyst();
    // 3 000 astral characters are 6 000 UTF-16 units but only 3 000 chars: accepted by Rust.
    await expect(
      backend.sendAiChat({ requestId: "r9", question: "😀".repeat(3_000), scanId }),
    ).resolves.toBeDefined();
    // Trailing whitespace counts: 4 000 chars plus one space is refused.
    await expect(
      backend.sendAiChat({
        requestId: "r10",
        question: `${"x".repeat(MAX_QUESTION_LENGTH)} `,
        scanId,
      }),
    ).rejects.toMatchObject({ error: { code: "AI_QUESTION_TOO_LONG" } });
  });

  it("checks the switch before the empty question, like the Rust analyst", async () => {
    const { backend, scanId } = await analyst();
    await backend.updateAiSettings({ enabled: false });
    const { events, off } = collect(backend);
    await expect(
      backend.sendAiChat({ requestId: "r11", question: "   ", scanId }),
    ).rejects.toMatchObject({ error: { code: "AI_DISABLED" } });
    off();
    expect(events.map((e) => e.kind)).toEqual(["started", "failed"]);
  });

  it("refuses an empty question after `started`, then `failed`", async () => {
    const { backend, scanId } = await analyst();
    const { events, off } = collect(backend);
    await expect(
      backend.sendAiChat({ requestId: "r12", question: "   ", scanId }),
    ).rejects.toMatchObject({ error: { code: "AI_EMPTY_QUESTION" } });
    off();
    expect(events.map((e) => e.kind)).toEqual(["started", "failed"]);
  });

  it("rejects an oversized history turn with the Rust code and emits nothing", async () => {
    const { backend, scanId } = await analyst();
    const { events, off } = collect(backend);
    await expect(
      backend.sendAiChat({
        requestId: "r7",
        question: "And now?",
        scanId,
        history: [{ role: "assistant", content: "x".repeat(MAX_HISTORY_TURN_LENGTH + 1) }],
      }),
    ).rejects.toMatchObject({ error: { code: "AI_HISTORY_TOO_LONG", category: "validation" } });
    off();
    expect(events).toHaveLength(0);
  });

  it("answers the same question identically every time", async () => {
    const first = await analyst();
    const a = await first.backend.sendAiChat({
      requestId: "r6",
      question: "How old is the data?",
      scanId: first.scanId,
    });
    const second = await analyst();
    const b = await second.backend.sendAiChat({
      requestId: "r6",
      question: "How old is the data?",
      scanId: second.scanId,
    });
    expect(a).toEqual(b);
  });
});
