import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import {
  extractBlock,
  oklchStringToRgba,
  parseCssCustomProperties,
  ratio,
  textOverTint,
} from "./contrast-math";

// Everything below is derived from the live globals.css at test time -- no colour values are
// hardcoded here. If a future edit to a token regresses contrast, these assertions recompute
// from the new value and fail instead of silently shipping.

const cssPath = join(__dirname, "../../styles/globals.css");
const css = readFileSync(cssPath, "utf-8");

const light = parseCssCustomProperties(extractBlock(css, /:root\s*\{/));
const dark = parseCssCustomProperties(extractBlock(css, /\.dark\s*\{/));

function tok(theme: Record<string, string>, name: string): string {
  const v = theme[name];
  if (!v) throw new Error(`Token --${name} not found`);
  return v;
}

describe("contrast-math sanity", () => {
  it("oklch(1 0 0) is pure white", () => {
    const white = oklchStringToRgba("oklch(1 0 0)");
    expect(white.r).toBeCloseTo(1, 5);
    expect(white.g).toBeCloseTo(1, 5);
    expect(white.b).toBeCloseTo(1, 5);
  });

  it("gamma-space compositing matches the well-known 50%-black-over-white = #808080 result", () => {
    const r = ratio("oklch(0 0 0)", "oklch(1 0 0)", 0.5);
    // 50% black over white gamma-composites to #808080, which is ~3.98:1 vs white; this pins the
    // compositing model to what browsers actually render (gamma-space "over", not linear-light).
    expect(r).toBeCloseTo(3.977, 2);
  });
});

describe("token parsing", () => {
  it("finds the expected token set in both themes", () => {
    for (const name of ["background", "card", "muted", "border", "input", "ring", "destructive"]) {
      expect(light[name], `light --${name}`).toBeTruthy();
      expect(dark[name], `dark --${name}`).toBeTruthy();
    }
  });
});

// WCAG 1.4.11 non-text contrast (focus indicators, UI component boundaries): 3.0
const UI_MIN = 3.0;
// WCAG 1.4.3 normal text contrast (badge/label text): 4.5
const TEXT_MIN = 4.5;

/**
 * Read the ring opacity out of the component source rather than restating it here.
 *
 * The tokens and the opacity fraction are two halves of one ratio: a token that
 * clears 3:1 at /65 fails at /30. Hardcoding the fraction would let someone
 * lower it in the component and still see this suite pass, which is the exact
 * failure mode these tests exist to prevent.
 */
function ringOpacityFrom(file: string, pattern: RegExp): number {
  const src = readFileSync(join(__dirname, "../ui", file), "utf-8");
  const match = pattern.exec(src);
  if (!match) throw new Error(`No focus ring opacity found in ui/${file} for ${pattern}`);
  return Number(match[1]) / 100;
}

// The shared focus ring, applied by every standard control.
const RING_OPACITY = ringOpacityFrom("button.tsx", /focus-visible:ring-ring\/(\d+)/);

describe("focus ring vs background/card (WCAG 1.4.11, >=3:1)", () => {
  it("light", () => {
    expect(
      ratio(tok(light, "ring"), tok(light, "background"), RING_OPACITY),
    ).toBeGreaterThanOrEqual(UI_MIN);
    expect(ratio(tok(light, "ring"), tok(light, "card"), RING_OPACITY)).toBeGreaterThanOrEqual(
      UI_MIN,
    );
  });

  it("dark", () => {
    expect(ratio(tok(dark, "ring"), tok(dark, "background"), RING_OPACITY)).toBeGreaterThanOrEqual(
      UI_MIN,
    );
    expect(ratio(tok(dark, "ring"), tok(dark, "card"), RING_OPACITY)).toBeGreaterThanOrEqual(
      UI_MIN,
    );
  });
});

describe("form control boundary (border-input, WCAG 1.4.11, >=3:1)", () => {
  it("light --input vs --background", () => {
    expect(ratio(tok(light, "input"), tok(light, "background"))).toBeGreaterThanOrEqual(UI_MIN);
  });

  it("dark --input vs --background", () => {
    expect(ratio(tok(dark, "input"), tok(dark, "background"))).toBeGreaterThanOrEqual(UI_MIN);
  });
});

describe("decorative border (card edges/dividers, deliberately not held to 3:1)", () => {
  // --border is a decorative boundary (Card also has shadow-sm as a non-colour cue), not the
  // sole way to identify a control, so WCAG 1.4.11 doesn't strictly bind it -- but it should
  // still be clearly more visible than the pre-fix 1.27:1/1.34:1.
  it("light --border vs --background is at least legible", () => {
    expect(ratio(tok(light, "border"), tok(light, "background"))).toBeGreaterThanOrEqual(1.8);
  });

  it("dark --border vs --background is at least legible", () => {
    expect(ratio(tok(dark, "border"), tok(dark, "background"))).toBeGreaterThanOrEqual(1.8);
  });
});

describe("destructive button focus ring (WCAG 1.4.11, >=3:1)", () => {
  // The destructive variant overrides the shared ring with its own colour
  // (button.tsx: focus-visible:ring-destructive/75), so the base --ring fix
  // above does not cover it. A weak focus indicator matters most precisely
  // where the action is irreversible, which is why it is asserted separately.
  const DESTRUCTIVE_RING_OPACITY = ringOpacityFrom(
    "button.tsx",
    /focus-visible:ring-destructive\/(\d+)/,
  );

  it("light", () => {
    expect(
      ratio(tok(light, "destructive"), tok(light, "background"), DESTRUCTIVE_RING_OPACITY),
    ).toBeGreaterThanOrEqual(UI_MIN);
    expect(
      ratio(tok(light, "destructive"), tok(light, "card"), DESTRUCTIVE_RING_OPACITY),
    ).toBeGreaterThanOrEqual(UI_MIN);
  });

  it("dark", () => {
    expect(
      ratio(tok(dark, "destructive"), tok(dark, "background"), DESTRUCTIVE_RING_OPACITY),
    ).toBeGreaterThanOrEqual(UI_MIN);
    expect(
      ratio(tok(dark, "destructive"), tok(dark, "card"), DESTRUCTIVE_RING_OPACITY),
    ).toBeGreaterThanOrEqual(UI_MIN);
  });
});

describe("solid destructive button/badge pair (WCAG 1.4.3, >=4.5:1)", () => {
  it("light", () => {
    expect(
      ratio(tok(light, "destructive-foreground"), tok(light, "destructive")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });

  it("dark", () => {
    expect(
      ratio(tok(dark, "destructive-foreground"), tok(dark, "destructive")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });
});

describe("StatusBadge tint pairs vs --card (WCAG 1.4.3, >=4.5:1)", () => {
  // Mirrors status-badge.tsx's actual classes: border-X/30 bg-X/10 text-X-foreground dark:text-X
  // (warning uses /40 border, /15 bg -- same established pattern).
  it("light success (text-success-foreground on bg-success/10)", () => {
    expect(
      textOverTint(
        tok(light, "success-foreground"),
        tok(light, "success"),
        0.1,
        tok(light, "card"),
      ),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });

  it("light info (text-info-foreground on bg-info/10)", () => {
    expect(
      textOverTint(tok(light, "info-foreground"), tok(light, "info"), 0.1, tok(light, "card")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });

  it("light destructive (text-destructive on bg-destructive/10)", () => {
    expect(
      textOverTint(tok(light, "destructive"), tok(light, "destructive"), 0.1, tok(light, "card")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });

  it("light warning (text-warning-foreground on bg-warning/15)", () => {
    expect(
      textOverTint(
        tok(light, "warning-foreground"),
        tok(light, "warning"),
        0.15,
        tok(light, "card"),
      ),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });

  it("dark success (dark:text-success on bg-success/10)", () => {
    expect(
      textOverTint(tok(dark, "success"), tok(dark, "success"), 0.1, tok(dark, "card")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });

  it("dark info (dark:text-info on bg-info/10)", () => {
    expect(
      textOverTint(tok(dark, "info"), tok(dark, "info"), 0.1, tok(dark, "card")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });

  it("dark destructive (text-destructive on bg-destructive/10)", () => {
    expect(
      textOverTint(tok(dark, "destructive"), tok(dark, "destructive"), 0.1, tok(dark, "card")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });

  it("dark warning (dark:text-warning on bg-warning/15)", () => {
    expect(
      textOverTint(tok(dark, "warning"), tok(dark, "warning"), 0.15, tok(dark, "card")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });
});

describe("progress bar fill vs track (WCAG 1.4.11, >=3:1)", () => {
  it("light warning fill vs muted track", () => {
    expect(ratio(tok(light, "warning"), tok(light, "muted"))).toBeGreaterThanOrEqual(UI_MIN);
  });
});

describe("ViewTabs warning consumer (token-level fix, src/features/explorer/components/ViewTabs.tsx:96)", () => {
  it("dark bg-warning/25 text-warning-foreground dark:text-warning vs card", () => {
    expect(
      textOverTint(tok(dark, "warning"), tok(dark, "warning"), 0.25, tok(dark, "card")),
    ).toBeGreaterThanOrEqual(TEXT_MIN);
  });
});
