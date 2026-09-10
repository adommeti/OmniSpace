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
const SCAN = "scan-errors-01";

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

  // Rust twins: capability::tests::the_unavailable_refusal_is_one_stable_code
  // and elevation::tests::an_unsupported_platform_refuses_before_creating_a_task.
  it("states the same non-Windows reason and the same unavailable refusal as Rust", async () => {
    const backend = mock({ elevationSupported: false });
    const caps = await backend.getElevationCapabilities();
    expect(caps.reason).toBe(
      "Elevation is a Windows mechanism (UAC + a privileged helper). This platform has no " +
        "supported equivalent, so OmniSpace refuses rather than approximating one.",
    );
    await expect(backend.startElevatedScan({ scanId: SCAN, root: ROOT })).rejects.toMatchObject({
      error: {
        code: "ELEVATION_UNAVAILABLE",
        category: "internal",
        message: "Elevated tasks are not available in this build.",
      },
    });
    backend.dispose();
  });

  // Rust twin: elevation::tests::a_root_is_required.
  it("refuses an empty root the same way Rust does", async () => {
    const backend = mock();
    await expect(backend.startElevatedScan({ scanId: SCAN, root: "   " })).rejects.toMatchObject({
      error: {
        code: "ELEVATION_ROOT_REQUIRED",
        category: "validation",
        message: "An elevated task needs the folder it is for.",
      },
    });
    backend.dispose();
  });

  // Rust twin: elevation::tests::a_second_elevation_is_refused_while_one_is_waiting_for_consent.
  it("refuses a second elevation while one is active, with the Rust code", async () => {
    const backend = mock();
    await backend.startElevatedScan({ scanId: SCAN, root: ROOT });
    await expect(backend.startElevatedScan({ scanId: SCAN, root: ROOT })).rejects.toMatchObject({
      error: {
        code: "ELEVATION_TASK_ACTIVE",
        category: "validation",
        message: "Another elevated task is already waiting for consent.",
      },
    });
    backend.dispose();
  });

  // Rust twin: commands::elevation::tests::cancelling_an_unknown_task_is_a_validation_error.
  it("refuses to cancel an unknown task with the Rust code", async () => {
    const backend = mock();
    await expect(backend.cancelElevatedTask({ taskId: "el-nope" })).rejects.toMatchObject({
      error: {
        code: "ELEVATION_TASK_NOT_FOUND",
        category: "validation",
        message: "No such elevated task.",
      },
    });
    backend.dispose();
  });

  // Rust twin: elevation::tests::a_prompt_that_is_still_on_screen_cannot_be_cancelled_from_here.
  it("refuses to cancel a task still waiting for consent", async () => {
    const backend = mock();
    let pending: Promise<unknown> | undefined;
    const unsubscribe = backend.onElevationEvent((task) => {
      if (task.state === "requesting" && !pending) {
        pending = backend.cancelElevatedTask({ taskId: task.taskId });
      }
    });
    await backend.startElevatedScan({ scanId: SCAN, root: ROOT });
    await expect(pending).rejects.toMatchObject({
      error: {
        code: "ELEVATION_PROMPT_NOT_CANCELLABLE",
        category: "validation",
        message: "The Windows consent prompt can only be answered by the user.",
      },
    });
    unsubscribe();
    backend.dispose();
  });

  // Rust twin: elevation::tests::cancelling_a_finished_task_is_idempotent.
  it("lets a cancel of an already-finished task through unchanged", async () => {
    const backend = mock();
    const started = await backend.startElevatedScan({ scanId: SCAN, root: ROOT });
    backend.tick(3);
    const cancelled = await backend.cancelElevatedTask({ taskId: started.taskId });
    expect(cancelled.state).toBe("completed");
    expect(cancelled.entriesSeen).toBe(1200);
    backend.dispose();
  });

  // Rust twin: query/sqlite.rs -> db::scan_db::tests -> db_error (SCAN_DB_NOT_FOUND),
  // reached from commands::elevation::denied for an unknown scan.
  it("surfaces the query service's own error for denied paths on an unknown scan", async () => {
    const backend = mock();
    await expect(
      backend.getDeniedPaths({ scanId: "no-such-scan", limit: 10 }),
    ).rejects.toMatchObject({
      error: {
        code: "SCAN_DB_NOT_FOUND",
        category: "database",
        message: "The scan database does not exist",
      },
    });
    backend.dispose();
  });

  // Rust twin: commands::elevation::tests::starting_an_elevated_scan_for_one_still_running_is_refused.
  // Checked before capability, so a scan still running is refused even on an
  // unsupported platform — the same "scan lookup wins" precedence the first
  // test in this file pins for ELEVATION_SCAN_NOT_FOUND.
  it("refuses a scan that has not finished yet, before the UAC prompt", async () => {
    const backend = mock({ elevationSupported: false }); // seeded scans load by default
    await expect(
      backend.startElevatedScan({ scanId: "scan-running-01", root: ROOT }),
    ).rejects.toMatchObject({
      error: {
        code: "ELEVATION_SCAN_NOT_FINISHED",
        category: "validation",
        message: "This scan has not finished yet.",
      },
    });
    backend.dispose();
  });

  // Rust twin: elevation::graft::tests::failure_for_exit_code_10_and_14_are_the_helper_mismatch,
  // reached in the service via HelperSession::run -> map_client_error /
  // failure_for_exit_code (issue #27 acceptance criterion 4).
  it("ends a task failed with the Rust helper-mismatch code and message", async () => {
    const backend = mock({ elevationOutcome: "helperMismatch" });
    const started = await backend.startElevatedScan({ scanId: SCAN, root: ROOT });
    expect(started.state).toBe("running");
    backend.tick(3);
    // The settled record is not returned by `start`; cancelling a task past
    // its terminal state is a documented no-op read-back (see the
    // already-finished test above), which is what makes it safe to use here
    // purely to observe what `tick` produced.
    const settled = await backend.cancelElevatedTask({ taskId: started.taskId });
    expect(settled.state).toBe("failed");
    expect(settled.entriesSeen).toBeGreaterThan(0);
    expect(settled.failure).toMatchObject({
      code: "ELEVATION_HELPER_MISMATCH",
      category: "internal",
      message: "The privileged helper does not match this build.",
    });
    backend.dispose();
  });

  // Rust twin: elevation::index::tests::opening_an_unknown_root_is_refused,
  // reached in the service via ElevationIndex::open once the graft attaches
  // (elevation::index::root_not_in_scan / elevation::graft::ELEVATION_ROOT_NOT_IN_SCAN).
  it("ends a task failed with the Rust root-not-in-scan code and message", async () => {
    const backend = mock({ elevationOutcome: "rootNotInScan" });
    const started = await backend.startElevatedScan({ scanId: SCAN, root: ROOT });
    expect(started.state).toBe("running");
    backend.tick(3);
    // As above: read the settled task back through a no-op cancel of an
    // already-terminal task, rather than relying on `start`'s return value.
    const settled = await backend.cancelElevatedTask({ taskId: started.taskId });
    expect(settled.state).toBe("failed");
    expect(settled.failure).toMatchObject({
      code: "ELEVATION_ROOT_NOT_IN_SCAN",
      category: "validation",
      message: "This folder is not part of the scan the elevation was requested for.",
    });
    backend.dispose();
  });
});
