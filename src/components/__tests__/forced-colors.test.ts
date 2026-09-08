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
// Comments carry prose that can incidentally read like a selector or a declaration (a
// closing `*/` is a bare `*`, a comment mentioning `forced-color-adjust: none` in passing
// is not a rule using it) -- strip them before doing any structural/selector matching below.
const rules = forced.replace(/\/\*[\s\S]*?\*\//g, "");

const SYSTEM =
  /^(Canvas|CanvasText|GrayText|ButtonFace|ButtonText|Highlight|HighlightText|LinkText)$/;

// Purely decorative at the :root level -- these need no forced-colors mapping there.
// --chart-3 is the exception: it gets its own local remap inside the selection rule
// instead, since that's the token the folder icon reads once a row is selected.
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
    expect(rules).toMatch(/:focus-visible[^{]*\{[^}]*outline:\s*2px\s+solid\s+Highlight/);
    expect(rules).toMatch(/outline-offset:/);
  });

  it("paints selection with Highlight/HighlightText", () => {
    expect(rules).toMatch(/\[aria-selected="true"\]/);
    // The selector list form (comma-joined with aria-current/aria-pressed/...), not the
    // single-selector :focus-visible override below it.
    const selectionRule = /\[aria-selected="true"\],[^{]*\{[^}]*\}/.exec(rules)?.[0] ?? "";
    expect(selectionRule).toMatch(/background-color:\s*Highlight/);
    expect(selectionRule).toMatch(/color:\s*HighlightText/);
  });

  it("keeps a visible focus outline on a selected row or tree item", () => {
    // Space/Shift+Arrow select the focused row, so :focus-visible + [aria-selected="true"]
    // is the normal keyboard path, not a corner case -- the outline must not blend into the
    // Highlight fill it is drawn on top of.
    expect(rules).toMatch(
      /\[aria-selected="true"\]:focus-visible[^{]*\{[^}]*outline-color:\s*HighlightText/,
    );
  });

  it("keeps the unchecked switch legible", () => {
    const unchecked =
      /\[data-slot="switch"\]\[data-state="unchecked"\][^{]*\{[^}]*\}/.exec(rules)?.[0] ?? "";
    expect(unchecked, "no forced-colors rule for the unchecked switch track").not.toBe("");
    // Track and thumb (CanvasText, mapped above) must not resolve to the same colour.
    expect(unchecked).not.toMatch(/background-color:\s*CanvasText/);
  });

  it("makes the progress fill visible with a bounded track", () => {
    expect(rules).toMatch(/\[data-slot="progress"\]/);
    expect(rules).toMatch(/progress-indicator[^}]*\}|progress"\]\s*>\s*div/);
    expect(rules).toMatch(/forced-color-adjust:\s*none/);
    expect(rules).toMatch(/Highlight/);
  });

  it("never opts a whole subtree out of the user's palette", () => {
    expect(rules).not.toMatch(
      /(^|[\s,])(\*|:root|html|body|#root)[^{]*\{[^}]*forced-color-adjust:\s*none/m,
    );
    // Container-level state selectors (selected rows, current nav items, pressed toggles)
    // wrap real descendants -- an opt-out there is the same subtree-wide mistake wearing a
    // different selector, and is what a container-only check above would miss.
    expect(rules).not.toMatch(
      /\[aria-(?:selected|current|pressed)[^\]]*\][^{]*\{[^}]*forced-color-adjust:\s*none/,
    );
    expect((rules.match(/forced-color-adjust:\s*none/g) ?? []).length).toBeLessThanOrEqual(6);
  });
});
