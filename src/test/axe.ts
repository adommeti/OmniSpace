/**
 * Automated accessibility assertions (Phase 16).
 *
 * Runs the axe-core rule engine against a rendered container and fails the test
 * with the offending markup inline, so a violation reads like a normal
 * assertion failure rather than a report you have to go and find.
 *
 * Scope, stated honestly: this runs in jsdom, which has no layout engine and no
 * real style resolution. Two families of rules therefore cannot work here and
 * are disabled rather than left to produce false passes:
 *
 * - `color-contrast` needs computed, composited colours. jsdom returns
 *   unresolved values, so axe either skips the node or reports nonsense.
 *   Contrast is covered instead by the computed token table in
 *   `docs/ACCESSIBILITY.md`, which does the oklch -> sRGB -> luminance
 *   arithmetic against the token definitions directly.
 * - Rules that depend on element geometry (target size, overlap) always pass in
 *   jsdom because every element measures 0x0. They are disabled for the same
 *   reason: a rule that cannot fail is worse than no rule, because it looks
 *   like coverage.
 *
 * Everything axe can genuinely evaluate from the DOM — names, roles, states,
 * landmark structure, heading order, label association, ARIA validity — is on.
 */
import axe, { type AxeResults, type ElementContext, type RunOptions, type Result } from "axe-core";

/** Rules jsdom cannot evaluate. See the module comment for why each is here. */
const JSDOM_BLIND_RULES = ["color-contrast", "target-size"] as const;

/**
 * WCAG 2.1 AA plus the ARIA correctness rules. `best-practice` is deliberately
 * excluded: it contains opinionated rules (e.g. region) that would fail on a
 * fragment rendered in isolation, and a suite that cries wolf gets muted.
 */
const TAGS = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa"];

export interface AxeCheckOptions {
  /**
   * Rule ids to disable for this call, with a comment saying why. Use sparingly
   * — a disabled rule is an accepted defect, not a passing test.
   */
  disable?: string[];
  /** Restrict to these tags instead of the WCAG AA default. */
  tags?: string[];
}

function formatViolations(violations: Result[]): string {
  return violations
    .map((violation) => {
      const nodes = violation.nodes
        .map((node) => `      ${node.html}\n        ${node.failureSummary ?? ""}`.trimEnd())
        .join("\n");
      return [
        `  [${violation.impact ?? "unknown"}] ${violation.id}: ${violation.help}`,
        `    ${violation.helpUrl}`,
        nodes,
      ].join("\n");
    })
    .join("\n\n");
}

/** Run axe over `container` and return the raw results. */
export async function runAxe(
  container: ElementContext,
  options: AxeCheckOptions = {},
): Promise<AxeResults> {
  const disabled = [...JSDOM_BLIND_RULES, ...(options.disable ?? [])];
  const runOptions: RunOptions = {
    runOnly: { type: "tag", values: options.tags ?? TAGS },
    rules: Object.fromEntries(disabled.map((id) => [id, { enabled: false }])),
    // jsdom has no frames; skipping the check keeps runs fast and deterministic.
    iframes: false,
    // Only violations are ever read, so only violations are aggregated. This
    // changes nothing about which rules run or which nodes they inspect; it
    // stops axe generating a unique CSS selector for every *passing* node.
    // That step is quadratic over structurally identical siblings, and on a
    // 200-row table (same cells, same buttons, same icons) it was 4.6s of a
    // 6.7s run — 309k `Element.matches` calls just to name nodes that pass.
    resultTypes: ["violations"],
  };
  return axe.run(container, runOptions);
}

/**
 * Assert `container` has no accessibility violations. Throws with every
 * violation and the exact markup that caused it.
 */
export async function expectNoAxeViolations(
  container: ElementContext,
  options: AxeCheckOptions = {},
): Promise<void> {
  const results = await runAxe(container, options);
  if (results.violations.length === 0) return;

  const count = results.violations.length;
  throw new Error(
    `${count} accessibility violation${count === 1 ? "" : "s"}:\n\n${formatViolations(
      results.violations,
    )}\n`,
  );
}
