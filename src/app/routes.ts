import { ROUTES, type RouteId } from "./navigation";

/** Scan-workspace views (UX_SPEC §6–§9). The first entry is the default. */
export const WORKSPACE_VIEWS = [
  "overview",
  "files",
  "treemap",
  "extensions",
  "age",
  "owners",
  "errors",
] as const;

export type WorkspaceView = (typeof WORKSPACE_VIEWS)[number];

export const DEFAULT_WORKSPACE_VIEW: WorkspaceView = "overview";

/**
 * Parsed hash route.
 *
 * `#/<id>` for plain pages; the scan workspace adds the scan, the view and a
 * flat string map of restorable state (`#/scans/<scanId>/<view>?scope=12&size=allocated…`).
 * The explorer feature owns the meaning/validation of `params`; the router only
 * guarantees they are short, well-formed key/value strings.
 */
export interface AppRoute {
  id: RouteId;
  scanId?: string;
  view?: WorkspaceView;
  params?: Readonly<Record<string, string>>;
}

const SCAN_ID_RE = /^[A-Za-z0-9_-]{1,80}$/;
const PARAM_KEY_RE = /^[a-z][a-zA-Z0-9]{0,23}$/;
const MAX_PARAM_VALUE = 512;
const MAX_PARAMS = 24;

function parseParams(search: string): Record<string, string> | undefined {
  if (!search) return undefined;
  const out: Record<string, string> = {};
  let count = 0;
  for (const [key, value] of new URLSearchParams(search)) {
    if (!PARAM_KEY_RE.test(key) || value.length > MAX_PARAM_VALUE || value.length === 0) continue;
    if (++count > MAX_PARAMS) break;
    out[key] = value;
  }
  return Object.keys(out).length > 0 ? out : undefined;
}

export function routeFromHash(hash: string): AppRoute {
  const stripped = hash.replace(/^#\/?/, "");
  const qIndex = stripped.indexOf("?");
  const pathPart = qIndex === -1 ? stripped : stripped.slice(0, qIndex);
  const search = qIndex === -1 ? "" : stripped.slice(qIndex + 1);
  const [idPart = "", ...rest] = pathPart.split("/");
  const id = (ROUTES as readonly string[]).includes(idPart) ? (idPart as RouteId) : "home";
  if (id !== "scans" || rest.length === 0) return { id };
  let scanId: string;
  try {
    scanId = decodeURIComponent(rest[0] ?? "");
  } catch {
    return { id };
  }
  if (!SCAN_ID_RE.test(scanId)) return { id };
  const route: AppRoute = { id, scanId };
  const viewPart = rest[1];
  if (viewPart !== undefined) {
    if (!(WORKSPACE_VIEWS as readonly string[]).includes(viewPart)) return { id, scanId };
    route.view = viewPart as WorkspaceView;
  }
  const params = parseParams(search);
  if (params) route.params = params;
  return route;
}

export function hashForRoute(route: AppRoute): string {
  if (route.id !== "scans" || !route.scanId) return `#/${route.id}`;
  let hash = `#/scans/${encodeURIComponent(route.scanId)}`;
  if (route.view) hash += `/${route.view}`;
  if (route.params) {
    const search = new URLSearchParams();
    for (const key of Object.keys(route.params).sort()) {
      const value = route.params[key];
      if (value !== undefined && value !== "") search.set(key, value);
    }
    const encoded = search.toString();
    if (encoded) hash += `?${encoded}`;
  }
  return hash;
}
