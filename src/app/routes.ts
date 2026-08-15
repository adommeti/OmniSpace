import { ROUTES, type RouteId } from "./navigation";

/** Parsed hash route. Only `scans` carries a parameter (`#/scans/<scanId>`). */
export interface AppRoute {
  id: RouteId;
  scanId?: string;
}

const SCAN_ID_RE = /^[A-Za-z0-9_-]{1,80}$/;

export function routeFromHash(hash: string): AppRoute {
  const [idPart = "", ...rest] = hash.replace(/^#\/?/, "").split("/");
  const id = (ROUTES as readonly string[]).includes(idPart) ? (idPart as RouteId) : "home";
  const param = rest.length > 0 ? decodeURIComponent(rest.join("/")) : undefined;
  if (id === "scans" && param && SCAN_ID_RE.test(param)) return { id, scanId: param };
  return { id };
}

export function hashForRoute(route: AppRoute): string {
  return route.id === "scans" && route.scanId
    ? `#/scans/${encodeURIComponent(route.scanId)}`
    : `#/${route.id}`;
}
