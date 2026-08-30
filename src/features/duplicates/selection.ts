import { useCallback, useState } from "react";

import type { DuplicateFile, OperationItemRef, OperationPlanGroup } from "@/lib/tauri";

/**
 * Selection across every group and page of one duplicate run (spec §4).
 *
 * Pure, immutable maps: `groupId -> memberKey -> member`. Paging only ever
 * re-reads this, so a member ticked on page 1 is still ticked after a trip
 * to page 3. Nothing here selects on the user's behalf — there is no
 * "select all", no "keep newest", no preselection (PRD FR-805).
 */

export interface SelectedMember {
  scanId: string;
  nodeId: number;
  groupId: number;
  size: number;
  displayPath: string;
  /** Total members of the group, as the group row reported it. */
  memberCount: number;
}

export type MemberKey = `${string}:${number}`;
export type GroupSelection = ReadonlyMap<MemberKey, SelectedMember>;
export type Selection = ReadonlyMap<number, GroupSelection>;

export interface SelectionSummary {
  count: number;
  groups: number;
  bytes: number;
}

export const EMPTY_SELECTION: Selection = new Map();

export function memberKey(ref: OperationItemRef): MemberKey {
  return `${ref.scanId}:${ref.nodeId}`;
}

/** Last path segment, whichever separator the scan recorded. */
export function fileName(displayPath: string): string {
  const cut = Math.max(displayPath.lastIndexOf("\\"), displayPath.lastIndexOf("/"));
  return cut === -1 ? displayPath : displayPath.slice(cut + 1);
}

export function isSelected(selection: Selection, file: DuplicateFile): boolean {
  return selection.get(file.groupId)?.has(memberKey(file)) ?? false;
}

export function selectedInGroup(selection: Selection, groupId: number): number {
  return selection.get(groupId)?.size ?? 0;
}

/** Every member of the group is selected. False for a group nothing is selected in. */
export function isFullySelected(selection: Selection, groupId: number): boolean {
  const group = selection.get(groupId);
  if (!group || group.size === 0) return false;
  const first = group.values().next().value;
  return first !== undefined && first.memberCount > 0 && group.size >= first.memberCount;
}

export function toggleMember(
  selection: Selection,
  file: DuplicateFile,
  memberCount: number,
): Selection {
  const key = memberKey(file);
  const group = new Map(selection.get(file.groupId) ?? []);
  if (group.has(key)) {
    group.delete(key);
  } else {
    group.set(key, {
      scanId: file.scanId,
      nodeId: file.nodeId,
      groupId: file.groupId,
      size: file.size,
      displayPath: file.displayPath,
      memberCount,
    });
  }
  const next = new Map(selection);
  if (group.size === 0) next.delete(file.groupId);
  else next.set(file.groupId, group);
  return next;
}

export function summarize(selection: Selection): SelectionSummary {
  let count = 0;
  let bytes = 0;
  for (const group of selection.values()) {
    for (const member of group.values()) {
      count += 1;
      bytes += member.size;
    }
  }
  return { count, groups: selection.size, bytes };
}

export function toItems(selection: Selection): OperationItemRef[] {
  const items: OperationItemRef[] = [];
  for (const group of selection.values()) {
    for (const member of group.values()) {
      items.push({ scanId: member.scanId, nodeId: member.nodeId });
    }
  }
  return items;
}

/** The `groups` context `operations::preview` uses for the every-copy warning. */
export function toPlanGroups(selection: Selection): OperationPlanGroup[] {
  const groups: OperationPlanGroup[] = [];
  for (const [groupId, group] of selection) {
    const members = [...group.values()];
    const memberCount = members[0]?.memberCount ?? 0;
    groups.push({
      groupId,
      memberCount,
      items: members.map((m) => ({ scanId: m.scanId, nodeId: m.nodeId })),
    });
  }
  return groups;
}

/** First selected member, for the quarantine-root suggestion. */
export function firstMember(selection: Selection): SelectedMember | undefined {
  for (const group of selection.values()) {
    for (const member of group.values()) return member;
  }
  return undefined;
}

interface SelectionState {
  runId: string | null;
  selection: Selection;
}

/**
 * Run-scoped selection. State remembers the run it belongs to; when the
 * requested run no longer matches, the state is reset to that run with an
 * empty selection during render (React's supported "adjusting state" pattern
 * — no `useEffect`, no render showing stale ticks), so a run's selection is
 * gone for good once another run has been shown.
 */
export function useDuplicateSelection(runId: string | null) {
  const [state, setState] = useState<SelectionState>({ runId, selection: EMPTY_SELECTION });
  if (state.runId !== runId) {
    setState({ runId, selection: EMPTY_SELECTION });
  }
  const selection = state.runId === runId ? state.selection : EMPTY_SELECTION;

  const toggle = useCallback(
    (file: DuplicateFile, memberCount: number) =>
      setState((prev) => ({
        runId,
        selection: toggleMember(
          prev.runId === runId ? prev.selection : EMPTY_SELECTION,
          file,
          memberCount,
        ),
      })),
    [runId],
  );
  const clear = useCallback(() => setState({ runId, selection: EMPTY_SELECTION }), [runId]);

  return { selection, toggle, clear };
}
