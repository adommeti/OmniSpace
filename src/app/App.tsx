import { useCallback, useEffect, useState } from "react";

import { AiPage } from "@/features/ai";
import { AnalyticsPage } from "@/features/analytics";
import { DiagnosticsPage } from "@/features/diagnostics";
import { DuplicatesPage } from "@/features/duplicates";
import { OperationsPage } from "@/features/operations";
import { routeParamsFromWorkspaceState } from "@/features/explorer";
import { ScanDetailPage, ScansPage } from "@/features/scans";
import { SettingsPage } from "@/features/settings";
import type { OmniSpaceBackend } from "@/lib/backend";

import { AppShell } from "./AppShell";
import { DesignDemoPage } from "./DesignDemoPage";
import { HomePage } from "./HomePage";
import type { RouteId } from "./navigation";
import { AppProviders } from "./providers";
import { type AppRoute, hashForRoute, routeFromHash } from "./routes";

function RouteView({ route, onNavigate }: { route: AppRoute; onNavigate: (r: AppRoute) => void }) {
  const openScan = (scanId: string) => onNavigate({ id: "scans", scanId });
  switch (route.id) {
    case "home":
      return <HomePage onOpenScan={openScan} />;
    case "scans":
      return route.scanId ? (
        <ScanDetailPage
          key={route.scanId}
          scanId={route.scanId}
          view={route.view}
          params={route.params}
          onBack={() => onNavigate({ id: "scans" })}
          onWorkspaceChange={(state) =>
            onNavigate({
              id: "scans",
              scanId: route.scanId,
              view: state.view,
              params: routeParamsFromWorkspaceState(state),
            })
          }
        />
      ) : (
        <ScansPage onOpenScan={openScan} />
      );
    case "analyze":
      return (
        <AnalyticsPage onOpenScan={(scanId, view) => onNavigate({ id: "scans", scanId, view })} />
      );
    case "duplicates":
      return <DuplicatesPage />;
    case "operations":
      return <OperationsPage />;
    case "ai":
      return <AiPage scanId={route.scanId} onNavigate={onNavigate} />;
    case "settings":
      return <SettingsPage />;
    case "diagnostics":
      return <DiagnosticsPage />;
    case "design":
      return import.meta.env.DEV ? <DesignDemoPage /> : <HomePage onOpenScan={openScan} />;
  }
}

interface AppProps {
  /** Test seam: inject a backend (e.g. a paused mock). */
  backend?: OmniSpaceBackend;
}

export function App({ backend }: AppProps) {
  const [route, setRouteState] = useState<AppRoute>(() => routeFromHash(window.location.hash));

  const navigate = useCallback((next: AppRoute) => {
    setRouteState(next);
    window.history.replaceState(null, "", hashForRoute(next));
  }, []);
  const navigateId = useCallback((id: RouteId) => navigate({ id }), [navigate]);

  useEffect(() => {
    const onHashChange = () => setRouteState(routeFromHash(window.location.hash));
    window.addEventListener("hashchange", onHashChange);
    return () => window.removeEventListener("hashchange", onHashChange);
  }, []);

  return (
    <AppProviders backend={backend}>
      <AppShell route={route} onNavigate={navigateId} onNavigateRoute={navigate}>
        <RouteView route={route} onNavigate={navigate} />
      </AppShell>
    </AppProviders>
  );
}
