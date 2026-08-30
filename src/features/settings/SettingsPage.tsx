import { useQuery } from "@tanstack/react-query";

import { ErrorState } from "@/components/states";
import { StatusBadge } from "@/components/status-badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { useBackend } from "@/lib/backend";
import { getAppInfo, isBackendAvailable, toAppError } from "@/lib/tauri";

import { AiProviderCard } from "./components/AiProviderCard";
import { OperationsCard } from "./components/OperationsCard";
import { PerformanceCard } from "./components/PerformanceCard";
import { ScanDefaultsCard } from "./components/ScanDefaultsCard";
import { SmbQuarantineCard } from "./components/SmbQuarantineCard";
import { UpdatesCard } from "./components/UpdatesCard";

const appInfoQueryKey = ["app", "info"] as const;

export function SettingsPage() {
  const backend = useBackend();
  const query = useQuery({
    queryKey: appInfoQueryKey,
    queryFn: getAppInfo,
    enabled: isBackendAvailable(),
  });

  return (
    <div className="mx-auto grid max-w-5xl gap-4 lg:grid-cols-2">
      <div className="lg:col-span-2">
        <ScanDefaultsCard />
      </div>
      <PerformanceCard />
      <OperationsCard />
      <div className="lg:col-span-2">
        <SmbQuarantineCard />
      </div>
      <Card>
        <CardHeader>
          <CardTitle>Backend</CardTitle>
          <CardDescription>Rust core behind this window.</CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-3 text-sm">
          <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
            <dt className="text-muted-foreground">Data source</dt>
            <dd>
              {backend.kind === "mock" ? (
                <StatusBadge tone="info">Simulated backend</StatusBadge>
              ) : (
                <StatusBadge tone="success">Rust core</StatusBadge>
              )}
            </dd>
          </dl>
          {!isBackendAvailable() && (
            <p role="status" className="text-muted-foreground">
              Browser preview — the OmniSpace backend is not connected.
            </p>
          )}
          {isBackendAvailable() && query.isPending && <Skeleton className="h-20" />}
          {query.isError && (
            <ErrorState
              compact
              error={toAppError(query.error)}
              onRetry={() => void query.refetch()}
            />
          )}
          {query.isSuccess && (
            <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
              <dt className="text-muted-foreground">Name</dt>
              <dd>{query.data.name}</dd>
              <dt className="text-muted-foreground">Version</dt>
              <dd>{query.data.version}</dd>
              <dt className="text-muted-foreground">Platform</dt>
              <dd className="flex items-center gap-2">
                {query.data.platform}
                {query.data.debugBuild && <StatusBadge>debug</StatusBadge>}
              </dd>
              <dt className="text-muted-foreground">Scanner</dt>
              <dd>
                {query.data.scannerAvailable ? (
                  <StatusBadge tone="success">Available</StatusBadge>
                ) : (
                  <StatusBadge tone="neutral">Windows only</StatusBadge>
                )}
              </dd>
            </dl>
          )}
        </CardContent>
      </Card>
      <UpdatesCard />
      <AiProviderCard />
    </div>
  );
}
