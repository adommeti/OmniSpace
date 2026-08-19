import { ErrorState } from "@/components/states";
import { StatusBadge } from "@/components/status-badge";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Skeleton } from "@/components/ui/skeleton";
import { useBackend } from "@/lib/backend";
import type { ScanDiagnostics } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import { collectClientInfo } from "../client-info";

interface SystemInfoCardProps {
  diagnostics?: ScanDiagnostics;
  isPending: boolean;
  error?: unknown;
  onRetry?: () => void;
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <>
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0 break-words">{children}</dd>
    </>
  );
}

/**
 * Everything a support reply needs to know before reading the numbers: which
 * build, which machine, which window (PRD FR-1400).
 *
 * The application half comes from the Rust core (`app` inside the scan
 * diagnostics, so it works in browser preview too); the window half is read
 * here, because Rust cannot see which webview is rendering the page.
 */
export function SystemInfoCard({ diagnostics, isPending, error, onRetry }: SystemInfoCardProps) {
  const backend = useBackend();
  const client = collectClientInfo(backend.kind);

  return (
    <Card>
      <CardHeader>
        <CardTitle>System</CardTitle>
        <CardDescription>The build, the machine and the window.</CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-3 text-sm">
        {error != null && <ErrorState compact error={toAppError(error)} onRetry={onRetry} />}
        {!error && isPending && (
          <Skeleton className="h-24" aria-label="Loading system information" />
        )}
        {!error && !isPending && diagnostics && (
          <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1">
            <Row label="Application">
              {diagnostics.app.name} {diagnostics.app.version}
            </Row>
            <Row label="Platform">
              <span className="flex flex-wrap items-center gap-2">
                {diagnostics.app.platform}
                {diagnostics.app.debugBuild && <StatusBadge>debug</StatusBadge>}
              </span>
            </Row>
            <Row label="Scanner">
              {diagnostics.app.scannerAvailable ? (
                <StatusBadge tone="success">Available</StatusBadge>
              ) : (
                <StatusBadge tone="neutral">Windows only</StatusBadge>
              )}
            </Row>
            <Row label="Data source">
              {backend.kind === "mock" ? (
                <StatusBadge tone="info">Simulated backend</StatusBadge>
              ) : (
                <StatusBadge tone="success">Rust core</StatusBadge>
              )}
            </Row>
            <Row label="Snapshot taken">{diagnostics.generatedAt}</Row>
          </dl>
        )}

        <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 border-t pt-3">
          <Row label="React">{client.reactVersion}</Row>
          <Row label="Locale">
            {client.locale}
            {client.timeZone ? ` · ${client.timeZone}` : ""}
          </Row>
          <Row label="Window">{client.viewport}</Row>
          <Row label="Webview">
            <span className="font-mono text-xs">{client.userAgent}</span>
          </Row>
        </dl>

        <p className="text-muted-foreground text-xs">
          The operating system build number is not read by this application, and this build keeps no
          log files. An exported bundle names both omissions rather than leaving a gap.
        </p>
      </CardContent>
    </Card>
  );
}
