import { ScanSourceBadge, ScanStateBadge, StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatRelative } from "@/lib/formatting/date";
import { formatCount } from "@/lib/formatting/number";
import type { ScanSummary } from "@/lib/tauri";

interface RecentScansTableProps {
  scans: readonly ScanSummary[];
  now?: Date;
  onOpen: (scanId: string) => void;
}

/**
 * Dense list of finished scans. Columns carry priority: name/state always;
 * size and date hide below 768px container width; folders/errors below 1024px.
 * Wide content scrolls inside the table wrapper, never the page.
 */
export function RecentScansTable({ scans, now, onOpen }: RecentScansTableProps) {
  return (
    <div className="overflow-x-auto rounded-lg border">
      <table className="w-full min-w-[640px] border-collapse text-sm">
        <thead className="bg-muted/50 text-muted-foreground text-xs">
          <tr className="[&>th]:px-3 [&>th]:py-2 [&>th]:text-left [&>th]:font-medium">
            <th scope="col">Scan</th>
            <th scope="col">State</th>
            <th scope="col" className="text-right!">
              Logical
            </th>
            <th scope="col" className="hidden text-right! lg:table-cell">
              Allocated
            </th>
            <th scope="col" className="hidden text-right! lg:table-cell">
              Files
            </th>
            <th scope="col" className="hidden text-right! xl:table-cell">
              Errors
            </th>
            <th scope="col">Finished</th>
            <th scope="col">
              <span className="sr-only">Actions</span>
            </th>
          </tr>
        </thead>
        <tbody>
          {scans.map((scan) => (
            <tr
              key={scan.scanId}
              className="hover:bg-accent/40 border-t [&>td]:px-3 [&>td]:py-1.5 [&>td]:align-middle"
            >
              <td className="max-w-[280px]">
                <div className="truncate font-medium">{scan.displayName}</div>
                <div
                  className="text-muted-foreground truncate font-mono text-[11px]"
                  title={scan.displayPath}
                >
                  {scan.displayPath}
                </div>
              </td>
              <td>
                <div className="flex flex-wrap items-center gap-1">
                  <ScanStateBadge state={scan.state} />
                  {scan.staleAt && <StatusBadge tone="warning">Out of date</StatusBadge>}
                  <ScanSourceBadge source={scan.source} />
                </div>
              </td>
              <td className="text-right whitespace-nowrap tabular-nums">
                {formatBytes(scan.logicalBytes)}
              </td>
              <td className="hidden text-right whitespace-nowrap tabular-nums lg:table-cell">
                {formatBytes(scan.allocatedBytes)}
              </td>
              <td className="hidden text-right tabular-nums lg:table-cell">
                {formatCount(scan.fileCount)}
              </td>
              <td className="hidden text-right tabular-nums xl:table-cell">
                {scan.errorCount > 0 ? (
                  <span className="text-warning-foreground dark:text-warning">
                    {formatCount(scan.errorCount)}
                  </span>
                ) : (
                  <span className="text-muted-foreground">0</span>
                )}
              </td>
              <td className="text-muted-foreground whitespace-nowrap">
                {formatRelative(scan.completedAt ?? scan.startedAt, now)}
              </td>
              <td className="text-right">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => onOpen(scan.scanId)}
                  aria-label={`Open scan ${scan.displayName}`}
                >
                  Open
                </Button>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}
