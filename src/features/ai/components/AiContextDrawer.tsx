import { FileSearch } from "lucide-react";

import type { AppRoute } from "@/app/routes";
import { EmptyState } from "@/components/states";
import { StatusBadge } from "@/components/status-badge";
import { formatBytes } from "@/lib/formatting/bytes";
import type { ScanSummary, ToolInvocation } from "@/lib/tauri";

import { chipToRoute } from "../chip-route";

interface AiContextDrawerProps {
  scan?: ScanSummary;
  /** Tools the most recent answer used. */
  tools: ToolInvocation[];
  onNavigate?: (route: AppRoute) => void;
}

/**
 * What the last answer was built from (UX_SPEC §11: the panel states scan,
 * scope and timestamp; PRD FR-1106 requires the answer to disclose them).
 *
 * The drawer shows them independently of the prose, so a user can check the
 * grounding without taking the model's word for it — including the two facts
 * an answer most easily glosses over: that the scan is a snapshot from a
 * particular moment, and that some of it may be unreadable.
 */
export function AiContextDrawer({ scan, tools, onNavigate }: AiContextDrawerProps) {
  return (
    <div className="flex flex-col gap-4 p-4 text-sm">
      <section>
        <h2 className="mb-2 text-xs font-medium tracking-wide uppercase">Scan</h2>
        {scan ? (
          <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-xs">
            <dt className="text-muted-foreground">Root</dt>
            <dd className="truncate font-mono" title={scan.displayPath}>
              {scan.displayPath}
            </dd>
            <dt className="text-muted-foreground">State</dt>
            <dd>
              <StatusBadge tone={scan.errorCount > 0 ? "warning" : "neutral"}>
                {scan.state}
              </StatusBadge>
            </dd>
            <dt className="text-muted-foreground">Started</dt>
            <dd>{new Date(scan.startedAt).toLocaleString()}</dd>
            {scan.completedAt ? (
              <>
                <dt className="text-muted-foreground">Finished</dt>
                <dd>{new Date(scan.completedAt).toLocaleString()}</dd>
              </>
            ) : null}
            <dt className="text-muted-foreground">Indexed</dt>
            <dd>
              {scan.fileCount.toLocaleString()} files · {formatBytes(scan.logicalBytes)}
            </dd>
            {scan.errorCount > 0 ? (
              <>
                <dt className="text-muted-foreground">Unread</dt>
                <dd className="text-warning-foreground dark:text-warning">
                  {scan.errorCount.toLocaleString()} paths the scanner could not read
                </dd>
              </>
            ) : null}
            {scan.source === "imported" ? (
              <>
                <dt className="text-muted-foreground">Source</dt>
                <dd>Imported snapshot — not a live index of this machine</dd>
              </>
            ) : null}
          </dl>
        ) : (
          <p className="text-muted-foreground text-xs">No scan selected.</p>
        )}
      </section>

      <section className="min-w-0">
        <h2 className="mb-2 text-xs font-medium tracking-wide uppercase">Evidence</h2>
        {tools.length === 0 ? (
          <EmptyState
            icon={FileSearch}
            compact
            title="No queries yet"
            description="Ask a question and the queries behind the answer appear here."
          />
        ) : (
          <ol className="flex flex-col gap-2">
            {tools.map((invocation, index) => {
              const route = invocation.chip && onNavigate ? chipToRoute(invocation.chip) : null;
              return (
                <li key={`${invocation.tool}-${index}`} className="rounded-md border p-2">
                  <p className="font-mono text-xs">{invocation.tool}</p>
                  <pre className="text-muted-foreground mt-1 max-h-40 overflow-auto text-[11px] leading-snug">
                    {JSON.stringify(invocation.result, null, 2)}
                  </pre>
                  {route ? (
                    <button
                      type="button"
                      className="text-primary mt-1 text-xs underline underline-offset-2"
                      onClick={() => onNavigate?.(route)}
                    >
                      Open {invocation.chip?.label ?? "this view"}
                    </button>
                  ) : null}
                </li>
              );
            })}
          </ol>
        )}
      </section>
    </div>
  );
}
