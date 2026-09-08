import { useMemo, useState } from "react";

import { ErrorState } from "@/components/states";
import { NativeSelect } from "@/components/ui/native-select";
import { Skeleton } from "@/components/ui/skeleton";
import { IMPORTED_SCAN_DISABLED_REASON, SelectionOperations } from "@/features/operations";
import { useScans } from "@/features/scans/hooks";
import type { DuplicateRunConfig } from "@/lib/tauri";
import { isActiveDuplicateRun, toAppError } from "@/lib/tauri";

import { FailuresView } from "./components/FailuresView";
import { GroupsView } from "./components/GroupsView";
import { RunProgress } from "./components/RunProgress";
import { RunSetup } from "./components/RunSetup";
import {
  useCancelDuplicateRun,
  useDeleteDuplicateRun,
  useDuplicateEvents,
  useDuplicateRun,
  useDuplicateRuns,
  useStartDuplicateRun,
} from "./hooks";
import { firstMember, summarize, toItems, toPlanGroups, useDuplicateSelection } from "./selection";

/**
 * Duplicate workspace (UX_SPEC §10): choose scopes, run the staged analysis,
 * read the confirmed groups and what could be recovered. Members are picked
 * by hand, one at a time; the bottom bar then acts on the selection with the
 * explorer's own operations (copy, move, quarantine, delete, …).
 *
 * Two things this screen deliberately does not do: start on its own, and
 * nominate a copy for deletion.
 */
export function DuplicatesPage() {
  const scans = useScans();
  const runs = useDuplicateRuns();
  const start = useStartDuplicateRun();
  const cancel = useCancelDuplicateRun();
  const remove = useDeleteDuplicateRun();
  const [pinnedRunId, setPinnedRunId] = useState<string | null>(null);
  useDuplicateEvents();

  const list = runs.data ?? [];
  // Derived, not synchronised: follow the newest run until the user pins one,
  // and fall back to the newest again if the pinned run is deleted.
  const selectedRunId =
    pinnedRunId !== null && list.some((r) => r.runId === pinnedRunId)
      ? pinnedRunId
      : (list[0]?.runId ?? null);

  const { selection, toggle, clear } = useDuplicateSelection(selectedRunId);
  const summary = useMemo(() => summarize(selection), [selection]);
  const items = useMemo(() => toItems(selection), [selection]);
  const planGroups = useMemo(
    () => (selectedRunId === null ? [] : toPlanGroups(selection, selectedRunId)),
    [selection, selectedRunId],
  );
  // Imported scans are read-only for file operations (ADR-012); a duplicate
  // run only reads, so the selection is offered but its actions are blocked.
  const importedScanIds = useMemo(
    () => new Set((scans.data ?? []).filter((s) => s.source === "imported").map((s) => s.scanId)),
    [scans.data],
  );
  const touchesImported = items.some((item) => importedScanIds.has(item.scanId));
  // Fail closed: if the scan list could not be loaded, there is no way to
  // tell whether the selection touches an imported (read-only) snapshot, so
  // file operations stay blocked rather than silently allowed.
  const disabledReason = scans.isError
    ? "the scan list could not be loaded, so the offline-snapshot check cannot be made — retry above"
    : scans.data === undefined
      ? "the scan list is still loading, so the offline-snapshot check cannot be made yet"
      : touchesImported
        ? IMPORTED_SCAN_DISABLED_REASON
        : undefined;

  const run = useDuplicateRun(selectedRunId);
  const active = list.some(isActiveDuplicateRun);
  const current = run.data;
  const ready = current !== undefined && !isActiveDuplicateRun(current);

  const onStart = (config: DuplicateRunConfig) =>
    start.mutate(config, { onSuccess: (started) => setPinnedRunId(started.runId) });

  return (
    <div className="mx-auto flex max-w-[1600px] flex-col gap-6">
      <div>
        <h2 className="text-lg font-semibold tracking-tight">Duplicates</h2>
        <p className="text-muted-foreground text-sm">
          Staged analysis: files are grouped by size, sampled, then hashed. Only files with
          identical contents are reported — matching names and sizes are never enough.
        </p>
      </div>

      {scans.isPending && <Skeleton className="h-48" />}
      {scans.isError && (
        <ErrorState error={toAppError(scans.error)} onRetry={() => void scans.refetch()} />
      )}
      {scans.isSuccess && (
        <RunSetup
          scans={scans.data}
          busy={start.isPending}
          disabledReason={
            active
              ? "An analysis is already running; cancel it before starting another."
              : undefined
          }
          onStart={onStart}
        />
      )}

      {start.isError && (
        <ErrorState error={toAppError(start.error)} title="Could not start the analysis" />
      )}

      {list.length > 1 && (
        <label className="flex items-center gap-2 text-sm">
          <span className="text-muted-foreground">Analysis</span>
          <NativeSelect
            aria-label="Choose a duplicate analysis"
            className="max-w-md"
            value={selectedRunId ?? ""}
            onChange={(e) => setPinnedRunId(e.target.value)}
          >
            {list.map((item) => (
              <option key={item.runId} value={item.runId}>
                {new Date(item.startedAt).toLocaleString()} — {item.scopeSummary}
              </option>
            ))}
          </NativeSelect>
        </label>
      )}

      {run.isError && (
        <ErrorState
          error={toAppError(run.error)}
          title="Could not load the analysis"
          onRetry={() => void run.refetch()}
        />
      )}

      {current && (
        <>
          <RunProgress
            run={current}
            busy={cancel.isPending || remove.isPending}
            onCancel={() => cancel.mutate(current.runId)}
            onDelete={() => remove.mutate(current.runId)}
            actionError={
              cancel.isError && cancel.variables === current.runId
                ? toAppError(cancel.error)
                : remove.isError && remove.variables === current.runId
                  ? toAppError(remove.error)
                  : null
            }
          />
          <GroupsView
            runId={current.runId}
            ready={ready}
            selection={selection}
            onToggleMember={toggle}
          />
          <FailuresView runId={current.runId} ready={ready} />
        </>
      )}

      {summary.count > 0 && (
        <SelectionOperations
          items={items}
          groups={planGroups}
          initiatedBy="Duplicates selection"
          contextPath={firstMember(selection)?.displayPath}
          selectedBytes={summary.bytes}
          groupCount={summary.groups}
          onClear={clear}
          onStarted={clear}
          disabledReason={disabledReason}
        />
      )}
    </div>
  );
}
