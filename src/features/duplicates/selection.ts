/**
 * Selection across every group and page of one duplicate run (spec §4).
 *
 * Pure, immutable maps: `groupId -> { memberCount, members: memberKey -> member }`.
 * Paging only ever re-reads this, so a member ticked on page 1 is still
 * ticked after a trip to page 3. Nothing here selects on the user's behalf —
 * there is no "select all", no "keep newest", no preselection (PRD FR-805).
 */

import { useCallback, useState } from "react";

import type { DuplicateFile, OperationItemRef, OperationPlanGroup } from "@/lib/tauri";

/** One selected file within a group. */
export interface SelectedMember {
  scanId: string;
  nodeId: number;
  groupId: number;
  size: number;
  displayPath: string;
}

export type MemberKey = `${string}:${number}`;
export interface GroupSelection {
  /** Total members of the group, as the group row reported it. */
  readonly memberCount: number;
  readonly members: ReadonlyMap<MemberKey, SelectedMember>;
}
export type Selection = ReadonlyMap<number, GroupSelection>;

export interface SelectionSummary {
  count: number;
  groups: number;
  bytes: number;
}

export const EMPTY_SELECTION: Selection = new Map();

function memberKey(ref: OperationItemRef): MemberKey {
  return `${ref.scanId}:${ref.nodeId}`;
}

/** Last path segment, whichever separator the scan recorded. Expects a file path — a trailing separator yields "". */
export function fileName(displayPath: string): string {
  const cut = Math.max(displayPath.lastIndexOf("\\"), displayPath.lastIndexOf("/"));
  return cut === -1 ? displayPath : displayPath.slice(cut + 1);
}

/** Everything before the last path separator, whichever separator the scan recorded — "" when there is none. */
export function parentDir(displayPath: string): string {
  const cut = Math.max(displayPath.lastIndexOf("\\"), displayPath.lastIndexOf("/"));
  return cut === -1 ? "" : displayPath.slice(0, cut);
}

export function isSelected(selection: Selection, file: DuplicateFile): boolean {
  return selection.get(file.groupId)?.members.has(memberKey(file)) ?? false;
}

export function selectedInGroup(selection: Selection, groupId: number): number {
  return selection.get(groupId)?.members.size ?? 0;
}

/** Every member of the group is selected. False for a group nothing is selected in. */
export function isFullySelected(selection: Selection, groupId: number): boolean {
  const group = selection.get(groupId);
  if (!group || group.members.size === 0) return false;
  return group.memberCount > 0 && group.members.size >= group.memberCount;
}

export function toggleMember(
  selection: Selection,
  file: DuplicateFile,
  memberCount: number,
): Selection {
  const key = memberKey(file);
  const members = new Map(selection.get(file.groupId)?.members ?? []);
  if (members.has(key)) {
    members.delete(key);
  } else {
    members.set(key, {
      scanId: file.scanId,
      nodeId: file.nodeId,
      groupId: file.groupId,
      size: file.size,
      displayPath: file.displayPath,
    });
  }
  const next = new Map(selection);
  if (members.size === 0) next.delete(file.groupId);
  else next.set(file.groupId, { memberCount, members });
  return next;
}

export function summarize(selection: Selection): SelectionSummary {
  let count = 0;
  let bytes = 0;
  for (const group of selection.values()) {
    for (const member of group.members.values()) {
      count += 1;
      bytes += member.size;
    }
  }
  return { count, groups: selection.size, bytes };
}

export function toItems(selection: Selection): OperationItemRef[] {
  const items: OperationItemRef[] = [];
  for (const group of selection.values()) {
    for (const member of group.members.values()) {
      items.push({ scanId: member.scanId, nodeId: member.nodeId });
    }
  }
  return items;
}

/**
 * The `groups` context `operations::preview` uses for the every-copy
 * warning. Member counts are not sent — the service reads them from the run
 * store for `runId`.
 */
export function toPlanGroups(selection: Selection, runId: string): OperationPlanGroup[] {
  const groups: OperationPlanGroup[] = [];
  for (const [groupId, group] of selection) {
    groups.push({
      runId,
      groupId,
      items: [...group.members.values()].map((m) => ({ scanId: m.scanId, nodeId: m.nodeId })),
    });
  }
  return groups;
}

/** First selected member, for the quarantine-root suggestion. */
export function firstMember(selection: Selection): SelectedMember | undefined {
  for (const group of selection.values()) {
    for (const member of group.members.values()) return member;
  }
  return undefined;
}

interface SelectionState {
  runId: string | null;
  selection: Selection;
}

/**
 * Run-scoped selection. State remembers the run it belongs to; when the
 * requested run is a different, non-null run, the state is reset to that run
 * with an empty selection during render (React's supported "adjusting state"
 * pattern — no `useEffect`, no render showing stale ticks), so a run's
 * selection is gone for good once another run has been shown. A transient
 * `null` runId (nothing selected yet) is treated as "no run" rather than
 * "another run", so it never clears an existing selection.
 */
export function useDuplicateSelection(runId: string | null) {
  const [state, setState] = useState<SelectionState>(() => ({ runId, selection: EMPTY_SELECTION }));
  if (runId !== null && state.runId !== runId) {
    setState({ runId, selection: EMPTY_SELECTION });
  }
  const selection = state.runId === runId ? state.selection : EMPTY_SELECTION;

  const toggle = useCallback(
    (file: DuplicateFile, memberCount: number) =>
      setState((prev) => ({
        runId: runId ?? prev.runId,
        selection: toggleMember(
          prev.runId === runId ? prev.selection : EMPTY_SELECTION,
          file,
          memberCount,
        ),
      })),
    [runId],
  );
  const clear = useCallback(
    () => setState((prev) => ({ runId: runId ?? prev.runId, selection: EMPTY_SELECTION })),
    [runId],
  );

  return { selection, toggle, clear };
}
