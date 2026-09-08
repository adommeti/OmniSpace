import { emit } from "@tauri-apps/api/event";
import { clearMocks, mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { subscribeFileDrop, type FileDropEvent } from "../events";

describe("subscribeFileDrop", () => {
  beforeEach(() => {
    mockWindows("main");
    mockIPC(() => undefined, { shouldMockEvents: true });
  });

  afterEach(() => {
    clearMocks();
  });

  it("maps the four tauri://drag-* events to plain FileDropEvent DTOs", async () => {
    const seen: FileDropEvent[] = [];
    const unlisten = await subscribeFileDrop((event) => seen.push(event));

    await emit("tauri://drag-enter", { paths: ["C:\\a.omniscan"], position: { x: 1, y: 2 } });
    await emit("tauri://drag-over", { position: { x: 3, y: 4 } });
    await emit("tauri://drag-drop", { paths: ["C:\\a.omniscan"], position: { x: 5, y: 6 } });
    await emit("tauri://drag-leave", null);

    expect(seen).toEqual([
      { type: "enter", paths: ["C:\\a.omniscan"] },
      { type: "over" },
      { type: "drop", paths: ["C:\\a.omniscan"] },
      { type: "leave" },
    ]);

    unlisten();
  });
});
