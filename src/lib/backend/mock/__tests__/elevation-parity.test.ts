import { describe, expect, it } from "vitest";

import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import type { MockBackendOptions } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

/**
 * Every case here has a named Rust twin in src-tauri/src/commands/elevation.rs
 * or src-tauri/src/elevation/mod.rs (or capability.rs). The mock backend must
 * refuse with the same code, category and message as that twin, and in the
 * same order, so the two backends are interchangeable from the UI's point of
 * view.
 */
function mock(options: MockBackendOptions = {}) {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
    ...options,
  });
}

const ROOT = "\\\\fs02.corp.example\\home$";

describe("elevation mock parity with the Rust elevation service", () => {
  // Rust twin: starting_an_elevated_scan_for_an_unknown_scan_is_a_validation_error
  // in src-tauri/src/commands/elevation.rs.
  it("refuses an unknown scan before anything else, like the Rust command layer", async () => {
    const backend = mock({ elevationSupported: false }); // unsupported AND unknown: scan lookup must win
    await expect(
      backend.startElevatedScan({ scanId: "no-such-scan", root: ROOT }),
    ).rejects.toMatchObject({
      error: {
        code: "ELEVATION_SCAN_NOT_FOUND",
        category: "validation",
        message: "That scan does not exist.",
      },
    });
    backend.dispose();
  });
});
