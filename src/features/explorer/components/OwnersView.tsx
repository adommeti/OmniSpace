import { useState } from "react";

import { EmptyState, ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount, formatPercent } from "@/lib/formatting/number";
import type { OwnerStat } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { cn } from "@/lib/utils";

import { LIMITS, useOwnerBreakdown } from "../hooks";
import { formatSize, rollupSize, sizeValue } from "../size";
import { useWorkspace } from "../workspace-context";

const UNRESOLVED_KEY = "__unresolved__";

interface OwnerRow {
  key: string;
  label: string;
  sids: string[];
  unresolved: boolean;
  fileCount: number;
  bytes: ReturnType<typeof rollupSize>;
  staleBytes: number;
  staleFiles: number;
  members?: number;
}

/**
 * Owner ranking (UX_SPEC §9): top `LIMITS.owners` owners by size with stale
 * share, owner search (over the returned rows) and unresolved-SID grouping.
 * Owners that could not be resolved keep their SID visible.
 */
export function OwnersView({ compact = false }: { compact?: boolean }) {
  const { scan, state, nowMs, update, drillToFiles } = useWorkspace();
  const [search, setSearch] = useState("");
  const [groupUnresolved, setGroupUnresolved] = useState(true);
  const limit = compact ? LIMITS.overviewPreview : LIMITS.owners;
  const owners = useOwnerBreakdown(scan.scanId, {
    scope: state.scopeId,
    staleAfterDays: state.staleAfterDays,
    now: nowMs,
    limit,
  });

  if (owners.isPending) {
    return (
      <div className="flex flex-col gap-1.5" aria-busy="true">
        {Array.from({ length: compact ? 5 : 10 }, (_, i) => (
          <Skeleton key={i} className="h-8" />
        ))}
      </div>
    );
  }
  if (owners.isError) {
    return (
      <ErrorState
        compact={compact}
        error={toAppError(owners.error)}
        title="Owner breakdown unavailable"
        onRetry={() => void owners.refetch()}
      />
    );
  }
  const items = owners.data.items;
  const collected = items.some((o) => o.ownerSid !== null);
  if (!collected) {
    return (
      <EmptyState
        compact={compact}
        title="Owner information was not collected"
        description="Owner SIDs are gathered by the Admin profile (or a Custom profile with owner collection). Re-scan with owners enabled to rank by account."
      />
    );
  }

  const rows = buildRows(items, groupUnresolved && !compact, state.sizeMode);
  const needle = search.trim().toLowerCase();
  const filtered = needle
    ? rows.filter(
        (r) =>
          r.label.toLowerCase().includes(needle) ||
          r.sids.some((s) => s.toLowerCase().includes(needle)),
      )
    : rows;
  const maxBytes = Math.max(1, ...rows.map((r) => sizeValue(r.bytes)));

  return (
    <div className="flex flex-col gap-2">
      {!compact && (
        <div className="flex flex-wrap items-center gap-3 text-xs">
          <Input
            aria-label="Search owners"
            placeholder="Search account or SID (within top results)"
            className="h-8 w-72 text-xs"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
          />
          <label className="flex items-center gap-1.5">
            <Checkbox
              checked={groupUnresolved}
              onCheckedChange={(v) => setGroupUnresolved(v === true)}
            />
            Group unresolved SIDs
          </label>
          <label className="flex items-center gap-1.5">
            <span className="text-muted-foreground">Stale after</span>
            <StaleInput
              key={state.staleAfterDays}
              value={state.staleAfterDays}
              onApply={(days) => update({ staleAfterDays: days })}
            />
            <span className="text-muted-foreground">days</span>
          </label>
          <span className="text-muted-foreground">
            Top {formatCount(items.length)} owners by {state.sizeMode} size
            {owners.data.partial && " · provisional"}
          </span>
        </div>
      )}
      {filtered.length === 0 ? (
        <EmptyState
          compact
          title="No owner matches"
          description="Only the top owners returned by the query are searchable here."
        />
      ) : (
        <div className="overflow-x-auto rounded-lg border">
          <table className="w-full min-w-[40rem] text-xs">
            <thead className="bg-muted/50 text-muted-foreground text-left text-[11px] tracking-wide uppercase">
              <tr>
                <th scope="col" className="px-2 py-1.5 font-medium">
                  Owner
                </th>
                <th scope="col" className="px-2 py-1.5 text-right font-medium">
                  Files
                </th>
                <th scope="col" className="px-2 py-1.5 text-right font-medium">
                  Size
                </th>
                <th scope="col" className="px-2 py-1.5 font-medium">
                  Share
                </th>
                <th scope="col" className="px-2 py-1.5 text-right font-medium">
                  Stale
                </th>
                <th scope="col" className="px-2 py-1.5 text-right font-medium">
                  Stale %
                </th>
                {!compact && (
                  <th scope="col" className="px-2 py-1.5">
                    <span className="sr-only">Actions</span>
                  </th>
                )}
              </tr>
            </thead>
            <tbody>
              {filtered.map((row) => {
                const bytes = sizeValue(row.bytes);
                const stalePct =
                  row.bytes.value && row.bytes.value > 0 ? row.staleBytes / row.bytes.value : 0;
                return (
                  <tr key={row.key} className="hover:bg-accent/40 border-t">
                    <td className="max-w-[18rem] px-2 py-1.5">
                      <div
                        className={cn("truncate", row.unresolved && "font-mono text-[11px]")}
                        title={row.sids.join(", ")}
                      >
                        {row.label}
                      </div>
                      {row.unresolved && (
                        <div className="text-muted-foreground text-[10px]">
                          {row.members
                            ? `${formatCount(row.members)} SIDs without an account`
                            : "SID could not be resolved"}
                        </div>
                      )}
                    </td>
                    <td className="px-2 py-1.5 text-right tabular-nums">
                      {formatCount(row.fileCount)}
                    </td>
                    <td className="px-2 py-1.5 text-right tabular-nums">{formatSize(row.bytes)}</td>
                    <td className="w-40 px-2 py-1.5">
                      <div
                        className="bg-muted h-2 w-full overflow-hidden rounded"
                        aria-hidden="true"
                      >
                        <div
                          className="h-full rounded"
                          style={{
                            width: `${(bytes / maxBytes) * 100}%`,
                            backgroundColor: "var(--chart-1)",
                          }}
                        />
                      </div>
                    </td>
                    <td className="px-2 py-1.5 text-right tabular-nums">
                      {formatBytes(row.staleBytes)}
                    </td>
                    <td className="px-2 py-1.5 text-right tabular-nums">
                      {formatPercent(stalePct, 0)}
                    </td>
                    {!compact && (
                      <td className="px-2 py-1 text-right">
                        <Button
                          size="sm"
                          variant="ghost"
                          className="h-7"
                          disabled={row.sids.length === 0}
                          onClick={() =>
                            drillToFiles({
                              ownerSids: row.sids.slice(0, 200),
                              objectTypes: ["file"],
                            })
                          }
                        >
                          Files
                        </Button>
                        <Button
                          size="sm"
                          variant="ghost"
                          className="h-7"
                          disabled={row.sids.length === 0 || row.staleFiles === 0}
                          onClick={() =>
                            drillToFiles({
                              ownerSids: row.sids.slice(0, 200),
                              olderThanDays: state.staleAfterDays,
                              objectTypes: ["file"],
                            })
                          }
                        >
                          Stale
                        </Button>
                      </td>
                    )}
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

function buildRows(
  items: OwnerStat[],
  groupUnresolved: boolean,
  mode: "logical" | "allocated",
): OwnerRow[] {
  const rows: OwnerRow[] = [];
  let group: OwnerRow | undefined;
  for (const o of items) {
    const unresolved = o.ownerName === null;
    if (groupUnresolved && unresolved && o.ownerSid !== null) {
      if (!group) {
        group = {
          key: UNRESOLVED_KEY,
          label: "Unresolved SIDs",
          sids: [],
          unresolved: true,
          fileCount: 0,
          bytes: { value: 0, exact: true },
          staleBytes: 0,
          staleFiles: 0,
          members: 0,
        };
        rows.push(group);
      }
      const size = rollupSize(o, mode);
      group.sids.push(o.ownerSid);
      group.fileCount += o.fileCount;
      group.bytes = {
        value: (group.bytes.value ?? 0) + (size.value ?? 0),
        exact: group.bytes.exact && size.exact,
      };
      group.staleBytes += o.staleLogicalBytes;
      group.staleFiles += o.staleFileCount;
      group.members = (group.members ?? 0) + 1;
      continue;
    }
    rows.push({
      key: o.ownerSid ?? "none",
      label: o.ownerName ?? o.ownerSid ?? "Owner not collected",
      sids: o.ownerSid ? [o.ownerSid] : [],
      unresolved,
      fileCount: o.fileCount,
      bytes: rollupSize(o, mode),
      staleBytes: o.staleLogicalBytes,
      staleFiles: o.staleFileCount,
    });
  }
  return rows.sort((a, b) => sizeValue(b.bytes) - sizeValue(a.bytes));
}

function StaleInput({ value, onApply }: { value: number; onApply: (days: number) => void }) {
  const [draft, setDraft] = useState(String(value));
  const apply = () => {
    const days = Number(draft);
    if (Number.isInteger(days) && days >= 1 && days <= 36_500) {
      if (days !== value) onApply(days);
    } else setDraft(String(value));
  };
  return (
    <Input
      aria-label="Stale threshold in days"
      inputMode="numeric"
      className="h-8 w-20 text-xs tabular-nums"
      value={draft}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={apply}
      onKeyDown={(e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          apply();
        }
      }}
    />
  );
}
