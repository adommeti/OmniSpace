import type { AppRoute } from "@/app/routes";
import { WORKSPACE_VIEWS } from "@/app/routes";
import type { ToolChip } from "@/lib/tauri";
import { isChipView } from "@/lib/tauri";

/**
 * Route parameters a chip may carry (ADR-007 decision 4). Anything else is
 * dropped rather than passed through.
 *
 * Chips arrive over IPC alongside a language model's output. The backend builds
 * them from resolved arguments, not from what the model said — but this side
 * validates anyway, because "the other end already checked" is exactly the
 * assumption that makes an injected route land somewhere real (ADR-014
 * decision 5).
 */
const ALLOWED_PARAMS = new Set([
  "scope",
  "size",
  "q",
  "ext",
  "owner",
  "min",
  "max",
  "older",
  "newer",
  "types",
  "errors",
  "sort",
  "dir",
  "page",
  "olderThan",
  "stale",
]);

const SCAN_ID_RE = /^[A-Za-z0-9_-]{1,80}$/;
const MAX_PARAM_VALUE = 512;

/**
 * Turn a chip into a route, or `null` if it does not describe one this app can
 * navigate to. A `null` chip renders as plain text, never as a dead link.
 */
export function chipToRoute(chip: ToolChip): AppRoute | null {
  if (!SCAN_ID_RE.test(chip.scanId)) return null;
  if (!isChipView(chip.view)) return null;
  // Belt and braces: the two view unions are defined independently, in the
  // DTO layer and the router, and a chip must satisfy both.
  if (!(WORKSPACE_VIEWS as readonly string[]).includes(chip.view)) return null;

  const params: Record<string, string> = {};
  for (const [key, value] of chip.params ?? []) {
    if (!ALLOWED_PARAMS.has(key)) continue;
    if (typeof value !== "string" || value.length === 0 || value.length > MAX_PARAM_VALUE) continue;
    params[key] = value;
  }

  const route: AppRoute = { id: "scans", scanId: chip.scanId, view: chip.view };
  if (Object.keys(params).length > 0) route.params = params;
  return route;
}
