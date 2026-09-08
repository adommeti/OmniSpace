import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

import { extractBlock, parseCssCustomProperties } from "./contrast-math";

const css = readFileSync(join(__dirname, "../../styles/globals.css"), "utf-8");

/**
 * Brace-balanced body of an at-rule. contrast-math's extractBlock() stops at the first `}`,
 * which is fine for a flat `:root { ... }` block but cannot read a nested `@media` block.
 */
function atRuleBody(source: string, head: RegExp): string {
  const m = head.exec(source);
  if (!m) throw new Error(`Not found: ${head}`);
  let i = source.indexOf("{", m.index);
  const start = i + 1;
  let depth = 0;
  for (; i < source.length; i++) {
    const c = source[i];
    if (c === "{") depth++;
    else if (c === "}") {
      depth--;
      if (depth === 0) return source.slice(start, i);
    }
  }
  throw new Error("Unterminated block");
}

const forced = atRuleBody(css, /@media\s*\(forced-colors:\s*active\)/);

const SYSTEM =
  /^(Canvas|CanvasText|GrayText|ButtonFace|ButtonText|Highlight|HighlightText|LinkText)$/;

// Purely decorative tokens that need no forced-colors mapping.
const DECORATIVE_TOKENS = new Set([
  "radius",
  "chart-1",
  "chart-2",
  "chart-3",
  "chart-4",
  "chart-5",
]);

describe("forced-colors mapping in globals.css", () => {
  it("declares a @media (forced-colors: active) block", () => {
    expect(forced.length).toBeGreaterThan(0);
  });

  it("maps every painted :root token to a system colour", () => {
    const rootTokens = parseCssCustomProperties(extractBlock(css, /:root\s*\{/));
    const painted = Object.keys(rootTokens).filter((name) => !DECORATIVE_TOKENS.has(name));
    expect(painted.length).toBeGreaterThan(0);

    for (const name of painted) {
      const re = new RegExp(`--${name}:\\s*([^;]+);`);
      const m = re.exec(forced);
      expect(m, `--${name} is not remapped in the forced-colors block`).toBeTruthy();
      expect(m![1]!.trim(), `--${name} does not resolve to a system colour`).toMatch(SYSTEM);
    }
  });

  it("leaks no brand colour into forced colours", () => {
    expect(forced).not.toMatch(/oklch\(|oklab\(|#[0-9a-f]{3}/i);
  });

  it("gives the box-shadow focus rings an outline fallback", () => {
    expect(forced).toMatch(/:focus-visible[^{]*\{[^}]*outline:\s*2px\s+solid\s+Highlight/);
    expect(forced).toMatch(/outline-offset:/);
  });

  it("paints selection with Highlight/HighlightText", () => {
    expect(forced).toMatch(/\[aria-selected="true"\]/);
    const selectionRule = /\[aria-selected="true"\][^{]*\{[^}]*\}/.exec(forced)?.[0] ?? "";
    expect(selectionRule).toMatch(/background-color:\s*Highlight/);
    expect(selectionRule).toMatch(/color:\s*HighlightText/);
  });

  it("makes the progress fill visible with a bounded track", () => {
    expect(forced).toMatch(/\[data-slot="progress"\]/);
    expect(forced).toMatch(/progress-indicator[^}]*\}|progress"\]\s*>\s*div/);
    expect(forced).toMatch(/forced-color-adjust:\s*none/);
    expect(forced).toMatch(/Highlight/);
  });

  it("never opts a whole subtree out of the user's palette", () => {
    expect(forced).not.toMatch(
      /(^|[\s,])(\*|:root|html|body|#root)[^{]*\{[^}]*forced-color-adjust:\s*none/m,
    );
    expect((forced.match(/forced-color-adjust:\s*none/g) ?? []).length).toBeLessThanOrEqual(6);
  });
});
