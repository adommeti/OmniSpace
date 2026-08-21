/**
 * Automated accessibility checks for every major route (Phase 16 acceptance).
 *
 * These run the axe-core WCAG 2.1 AA ruleset against each route as actually
 * rendered, at both ends of the supported viewport range. They are the
 * automated half of the acceptance criterion; the manual keyboard review and
 * the computed contrast table live in `docs/ACCESSIBILITY.md`.
 *
 * What a failure here means: the route emitted markup that violates a rule axe
 * can decide from the DOM alone — a control with no accessible name, a broken
 * label association, an invalid ARIA attribute, a skipped heading level. It
 * does not mean the route "feels" inaccessible; that is what the manual review
 * is for.
 */
import { render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { expectNoAxeViolations } from "@/test/axe";
import { installMatchMedia } from "@/test/match-media";

import { App as RawApp } from "../App";

/** Paused backend: nothing ticks mid-assertion, so runs are deterministic. */
function renderRoute(hash: string) {
  window.location.hash = hash;
  return render(
    <RawApp
      backend={createMockBackend({ tickMs: null, latencyMs: 0, storage: memoryStorage() })}
    />,
  );
}

/**
 * Wait for the route's own heading before scanning. Without this axe races the
 * first paint and scans a loading skeleton, which passes trivially and would
 * make the whole suite meaningless.
 */
async function settled(name: RegExp) {
  await waitFor(() => expect(screen.getByRole("heading", { level: 1, name })).toBeInTheDocument());
}

/** `#/<id>` route id -> the level-1 heading that marks it as loaded. */
const ROUTE_CASES: ReadonlyArray<[hash: string, label: string, heading: RegExp]> = [
  ["#/home", "home", /omnispace|storage|overview|home/i],
  ["#/scans", "scans", /scans/i],
  ["#/analyze", "analyze", /analy/i],
  ["#/duplicates", "duplicates", /duplicate/i],
  ["#/operations", "operations", /operation/i],
  ["#/ai", "ai analyst", /ai analyst/i],
  ["#/settings", "settings", /settings/i],
  ["#/diagnostics", "diagnostics", /diagnostic/i],
];

/** Seeded scans covering the states whose markup differs most (see mock seed). */
const WORKSPACE_CASES: ReadonlyArray<[hash: string, label: string]> = [
  ["#/scans/scan-completed-01/overview", "workspace overview"],
  ["#/scans/scan-completed-01/files", "workspace files table"],
  ["#/scans/scan-completed-01/treemap", "workspace treemap"],
  ["#/scans/scan-completed-01/extensions", "workspace extensions"],
  ["#/scans/scan-completed-01/age", "workspace age"],
  ["#/scans/scan-completed-01/owners", "workspace owners"],
  ["#/scans/scan-errors-01/errors", "workspace errors"],
  ["#/scans/scan-running-01/overview", "workspace during an active scan"],
];

beforeEach(() => {
  window.location.hash = "";
});

afterEach(() => {
  window.location.hash = "";
});

describe("accessibility: major routes at 1280px", () => {
  for (const [hash, label, heading] of ROUTE_CASES) {
    it(`${label} has no axe violations`, async () => {
      const { container } = renderRoute(hash);
      await settled(heading);
      await expectNoAxeViolations(container);
    });
  }
});

/**
 * Raised from the 5s default: the errors view renders 25 rows x 4 columns and
 * axe then walks that whole subtree, which measures 5.5-5.8s on an idle machine
 * and more under parallel load. The work is genuine, not a hang — a tighter
 * limit just makes the suite fail based on how busy the CPU is.
 *
 * Raised again, from 20s, once the suite moved to the self-hosted Linux runner.
 * The measurement that forced it: the same 249 tests take 16.5s on a developer
 * Mac and 183s there, an order of magnitude apart, and "workspace errors" — the
 * single heaviest scan — was the one test that crossed 20s. It failed that way
 * on main before this branch existed. 60s is still nowhere near a hang: the
 * test completes in under 10s even on the slow machine.
 */
const WORKSPACE_TIMEOUT_MS = 60_000;

describe("accessibility: scan workspace views", () => {
  for (const [hash, label] of WORKSPACE_CASES) {
    it(
      `${label} has no axe violations`,
      async () => {
        const { container } = renderRoute(hash);
        await waitFor(() => expect(screen.getByRole("main")).toBeInTheDocument());
        await expectNoAxeViolations(container);
      },
      WORKSPACE_TIMEOUT_MS,
    );
  }
});

/**
 * 1024x768 is the stated floor. The rail collapses to icons here, which is
 * exactly where accessible names are most likely to go missing, so every route
 * is scanned again rather than spot-checked.
 */
describe("accessibility: major routes at the 1024px floor", () => {
  beforeEach(() => {
    installMatchMedia(1024);
  });

  for (const [hash, label, heading] of ROUTE_CASES) {
    it(`${label} has no axe violations at 1024px`, async () => {
      const { container } = renderRoute(hash);
      await settled(heading);
      await expectNoAxeViolations(container);
    });
  }
});
